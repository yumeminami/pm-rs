#!/usr/bin/env bash
# Request/result durability and actual continuous-service cash return.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PM_REDEMPTION_WORK_LEGACY_ENGINE:?point to a frozen e839bf8 auto-strategy reader}"
: "${PM_AUTO_SDK_PYTHON:?point to the pinned polymarket-client 0.20.1 environment}"
reports=$(mktemp -d)
finish() {
    if [[ -n ${PM_REDEMPTION_WORK_EVIDENCE_DIR:-} ]]; then
        mkdir -p "$PM_REDEMPTION_WORK_EVIDENCE_DIR"
        find "$reports" -maxdepth 1 -type f -exec cp {} "$PM_REDEMPTION_WORK_EVIDENCE_DIR/" \;
    fi
    rm -rf "$reports"
}
trap finish EXIT
for profile in debug release; do
    set --
    if [[ $profile == release ]]; then set -- --release; fi
    cargo test "$@" -p pm-engine -p pm-ctl --features auto-strategy,fault-injection --locked redemption
    cargo test "$@" -p pm-engine --features auto-strategy,fault-injection --locked cost_release
    cargo test "$@" -p pm-engine --lib --features auto-strategy,fault-injection --locked \
        --no-run --message-format=json > "$reports/$profile-artifacts.jsonl"
    cargo build "$@" -p pm-engine -p pm-ctl --features auto-strategy --locked
    python3 - "$profile" "$reports" <<'PY'
import json
import shutil
import sys
from pathlib import Path
profile, reports = sys.argv[1], Path(sys.argv[2])
destination = reports/profile
destination.mkdir()
for binary in ('pm-engine', 'pm-ctl'):
    shutil.copy2(Path('target')/profile/binary, destination/binary)
rows = [json.loads(line) for line in (reports/(profile+'-artifacts.jsonl')).read_text().splitlines()]
paths = [r['executable'] for r in rows if r.get('reason') == 'compiler-artifact'
         and r['target']['name'] == 'pm_engine' and r.get('executable')]
assert len(paths) == 1, paths
shutil.copy2(paths[0], destination/'tests')
PY
done
for profile in release debug; do
    python3 scripts/smoke_redemption_work.py --binary "$reports/$profile/pm-engine" \
        --tests "$reports/$profile/tests" --legacy-binary "$PM_REDEMPTION_WORK_LEGACY_ENGINE" \
        --output "$reports/crash-$profile.json"
    python3 scripts/smoke_automation_cost.py --binary "$reports/$profile/pm-engine" \
        --tests "$reports/$profile/tests" --legacy-binary "$PM_REDEMPTION_WORK_LEGACY_ENGINE" \
        --output "$reports/cost-crash-$profile.json"
    python3 scripts/smoke_automation_service.py --cycle --redemption --cost-release --binary "$reports/$profile/pm-engine" \
        --legacy-binary "$PM_REDEMPTION_WORK_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
        --output "$reports/service-$profile.json"
done
echo "ci_redemption_work.sh: ALL CHECKS PASSED (synthetic transactions, no live qualification)"
