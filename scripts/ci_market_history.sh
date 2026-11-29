#!/usr/bin/env bash
# Closed-market recovery, bounded working sets and authenticated service rollover.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PM_MARKET_HISTORY_LEGACY_ENGINE:?point to a frozen 38ac79f auto-strategy reader}"
: "${PM_AUTO_SDK_PYTHON:?point to the pinned polymarket-client 0.20.1 environment}"
reports=$(mktemp -d)
finish() {
    if [[ -n ${PM_MARKET_HISTORY_EVIDENCE_DIR:-} ]]; then
        mkdir -p "$PM_MARKET_HISTORY_EVIDENCE_DIR"
        find "$reports" -maxdepth 1 -type f -exec cp {} "$PM_MARKET_HISTORY_EVIDENCE_DIR/" \;
    fi
    rm -rf "$reports"
}
trap finish EXIT
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
for profile in debug release; do
    set --
    if [[ $profile == release ]]; then set -- --release; fi
    cargo test "$@" -p pm-ledger -p pm-engine -p pm-ctl --all-features --locked
    cargo test "$@" -p pm-engine --lib --all-features --locked --no-run --message-format=json > "$reports/$profile-artifacts.jsonl"
    cargo build "$@" -p pm-engine -p pm-ctl --features auto-strategy --locked
    python3 - "$profile" "$reports" <<'PY'
import json
from pathlib import Path
import shutil
import sys
profile, reports = sys.argv[1], Path(sys.argv[2])
dest = reports/profile
dest.mkdir()
rows = [json.loads(line) for line in (reports/(profile+'-artifacts.jsonl')).read_text().splitlines()]
tests = [r['executable'] for r in rows if r.get('reason') == 'compiler-artifact'
         and r['target']['name'] == 'pm_engine' and r.get('executable')]
assert len(tests) == 1, tests
shutil.copy2(tests[0], dest/'tests')
for binary in ('pm-engine', 'pm-ctl'): shutil.copy2(Path('target')/profile/binary, dest/binary)
PY
done
for profile in debug release; do
    "$reports/$profile/tests" --exact engine::automation_commands::tests::market_history_tests::market_history_crosses_original_instrument_capacity \
        --ignored --test-threads=1 > "$reports/capacity-$profile.log"
    python3 scripts/smoke_market_history.py --binary "$reports/$profile/pm-engine" \
        --tests "$reports/$profile/tests" --legacy-binary "$PM_MARKET_HISTORY_LEGACY_ENGINE" \
        --output "$reports/crash-$profile.json"
    python3 scripts/smoke_automation_service.py --cycle --redemption --cost-release --market-retirement \
        --binary "$reports/$profile/pm-engine" --legacy-binary "$PM_MARKET_HISTORY_LEGACY_ENGINE" \
        --sdk-python "$PM_AUTO_SDK_PYTHON" --output "$reports/service-$profile.json"
done
echo "ci_market_history.sh: ALL CHECKS PASSED (synthetic transactions, no live qualification)"
