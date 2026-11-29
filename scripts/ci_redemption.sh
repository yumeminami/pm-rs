#!/usr/bin/env bash
# Exact inventory conversion and read-only receipt acquisition, no live funds.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PM_REDEMPTION_LEGACY_ENGINE:?point to a frozen pre-redemption auto-strategy reader}"
reports=$(mktemp -d)
finish() {
    if [[ -n ${PM_REDEMPTION_EVIDENCE_DIR:-} ]]; then
        mkdir -p "$PM_REDEMPTION_EVIDENCE_DIR"
        find "$reports" -maxdepth 1 -type f -exec cp {} "$PM_REDEMPTION_EVIDENCE_DIR/" \;
    fi
    rm -rf "$reports"
}
trap finish EXIT
for profile in debug release; do
    set --
    if [[ $profile == release ]]; then set -- --release; fi
    cargo test "$@" -p pm-ledger -p pm-venue --locked
    cargo test "$@" -p pm-engine --features auto-strategy,fault-injection --locked redemptions
    cargo build "$@" -p pm-engine --features auto-strategy,fault-injection --locked
    cargo test "$@" -p pm-engine --lib --features auto-strategy,fault-injection --locked \
        --no-run --message-format=json > "$reports/$profile-artifacts.jsonl"
    python3 - "$profile" "$reports" <<'PY'
import json
from pathlib import Path
import shutil
import sys
profile, reports = sys.argv[1], Path(sys.argv[2])
destination = reports / profile
destination.mkdir()
shutil.copy2(Path('target') / profile / 'pm-engine', destination / 'pm-engine')
artifacts = [json.loads(line) for line in (reports / (profile + '-artifacts.jsonl')).read_text().splitlines()]
tests = [row['executable'] for row in artifacts if row.get('reason') == 'compiler-artifact'
         and row['target']['name'] == 'pm_engine' and row.get('executable')]
assert len(tests) == 1, tests
shutil.copy2(tests[0], destination / 'seed-test')
PY
done
for profile in release debug; do
    python3 scripts/smoke_redemption.py --binary "$reports/$profile/pm-engine" \
        --seed-test "$reports/$profile/seed-test" --legacy-binary "$PM_REDEMPTION_LEGACY_ENGINE" \
        --output "$reports/redemption-$profile.json"
done
echo "ci_redemption.sh: ALL CHECKS PASSED (loopback, no live venue qualification)"
