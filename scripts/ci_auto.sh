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
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test -p pm-risk -p pm-oms -p pm-venue --locked
for profile in debug release; do
    set --
    if [[ $profile == release ]]; then set -- --release; fi
    cargo test "$@" -p pm-engine -p pm-ctl --features auto-strategy --locked
    cargo test "$@" -p pm-engine --lib --features auto-strategy,fault-injection --locked \
        --no-run --message-format=json > "$reports/$profile-artifacts.jsonl"
    python3 - "$profile" "$reports" <<'PY'
import json
from pathlib import Path
import shutil
import sys
profile, reports = sys.argv[1], Path(sys.argv[2])
artifacts = [json.loads(line) for line in (reports / (profile + '-artifacts.jsonl')).read_text().splitlines()]
tests = [row['executable'] for row in artifacts if row.get('reason') == 'compiler-artifact'
         and row['target']['name'] == 'pm_engine' and row.get('executable')]
assert len(tests) == 1, tests
shutil.copy2(tests[0], reports / (profile + '-tests'))
PY
    cargo build "$@" -p pm-engine -p pm-ctl --features auto-strategy --locked
    python3 scripts/smoke_automation_parameters.py --binary "target/$profile/pm-engine" \
        --tests "$reports/$profile-tests" --legacy-binary "$PM_AUTO_LEGACY_ENGINE" \
        --output "$reports/parameters-crash-$profile.json"
    python3 scripts/smoke_automation_budget.py --binary "target/$profile/pm-engine" \
        --tests "$reports/$profile-tests" --legacy-binary "$PM_AUTO_LEGACY_ENGINE" \
        --output "$reports/budget-crash-$profile.json"
    python3 scripts/smoke_automation_taker.py --binary "target/$profile/pm-engine" \
        --legacy-binary "$PM_AUTO_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
        --output "$reports/taker-$profile.json"
    if [[ $profile == debug ]]; then
        python3 scripts/smoke_automation_service.py --binary "target/$profile/pm-engine" \
            --legacy-binary "$PM_AUTO_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
            --output "$reports/service-$profile.json"
    fi
    for scenario in history parameters; do
        # GitHub-hosted debug runs miss the 235 s enough_orders bound (47092440002,
        # 47110442257) and can miss the 60 s restart ready gate (47110402096).
        if [[ $scenario == history && $profile != release ]]; then continue; fi
        python3 scripts/smoke_automation_service.py "--$scenario" --binary "target/$profile/pm-engine" \
            --legacy-binary "$PM_AUTO_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
            --output "$reports/$scenario-$profile.json"
    done
done
echo "ci_auto.sh: ALL CHECKS PASSED (loopback, no live venue qualification)"
