#!/usr/bin/env bash
# Capacity and crash recovery of authenticated receipts, using only loopback peers.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PM_EXECUTION_LEGACY_ENGINE:?point to the frozen 6112930 auto-strategy reader}"
reports=$(mktemp -d)
finish() {
    if [[ -n ${PM_EXECUTION_EVIDENCE_DIR:-} ]]; then
        mkdir -p "$PM_EXECUTION_EVIDENCE_DIR"
        find "$reports" -maxdepth 1 -type f -exec cp {} "$PM_EXECUTION_EVIDENCE_DIR/" \;
    fi
    rm -rf "$reports"
}
trap finish EXIT
cargo test -p pm-ledger --locked
for profile in debug release; do
    set --
    if [[ $profile == release ]]; then set -- --release; fi
    cargo test "$@" -p pm-engine --lib --features auto-strategy --locked
    cargo build "$@" -p pm-engine -p pm-ctl --features auto-strategy --locked
    cargo test "$@" -p pm-engine --lib --features auto-strategy --locked \
        --no-run --message-format=json > "$reports/$profile-artifacts.jsonl"
    python3 - "$profile" "$reports" <<'PY'
import json
from pathlib import Path
import shutil
import sys

profile, reports = sys.argv[1], Path(sys.argv[2])
destination = reports / profile
destination.mkdir()
for name in ('pm-engine', 'pm-ctl'):
    shutil.copy2(Path('target') / profile / name, destination / name)
artifacts = [json.loads(line) for line in (reports / (profile + '-artifacts.jsonl')).read_text().splitlines()]
tests = [row['executable'] for row in artifacts if row.get('reason') == 'compiler-artifact'
         and row['target']['name'] == 'pm_engine' and row.get('executable')]
assert len(tests) == 1, tests
shutil.copy2(tests[0], destination / 'seed-test')
PY
done
# Finish all compilation before measuring the release binary's unchanged 60 s readiness gate.
# Debug startup after 4000 receipts missed the gate on both attempts of run 47092440002.
python3 scripts/smoke_execution_history.py --binary "$reports/release/pm-engine" \
    --seed-test "$reports/release/seed-test" \
    --legacy-binary "$PM_EXECUTION_LEGACY_ENGINE" \
    --output "$reports/executions-release.json"
echo "ci_execution_history.sh: ALL CHECKS PASSED (loopback, no live venue qualification)"
