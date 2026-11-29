#!/usr/bin/env bash
# Bound actual admission age without relaxing scan or durability rules.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PM_DISCOVERY_LEGACY_ENGINE:?point to a frozen pre-group-commit auto-strategy reader}"
reports=$(mktemp -d)
finish() {
    if [[ -n ${PM_DISCOVERY_EVIDENCE_DIR:-} ]]; then
        mkdir -p "$PM_DISCOVERY_EVIDENCE_DIR"
        find "$reports" -maxdepth 1 -type f -exec cp {} "$PM_DISCOVERY_EVIDENCE_DIR/" \;
    fi
    rm -rf "$reports"
}
trap finish EXIT
for profile in debug release; do
    set --
    if [[ $profile == release ]]; then set -- --release; fi
    cargo test "$@" -p pm-engine --lib --features auto-strategy,fault-injection --locked maintenance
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
rows = [json.loads(line) for line in (reports / (profile + '-artifacts.jsonl')).read_text().splitlines()]
paths = [r['executable'] for r in rows if r.get('reason') == 'compiler-artifact'
         and r['target']['name'] == 'pm_engine' and r.get('executable')]
assert len(paths) == 1, paths
shutil.copy2(paths[0], destination / 'engine-tests')
PY
done
for profile in release debug; do
    python3 scripts/smoke_discovery_commits.py --binary "$reports/$profile/pm-engine" \
        --tests "$reports/$profile/engine-tests" --legacy-binary "$PM_DISCOVERY_LEGACY_ENGINE" \
        --output "$reports/discovery-$profile.json"
done
echo "ci_discovery_commits.sh: ALL CHECKS PASSED (loopback; no live qualification)"
