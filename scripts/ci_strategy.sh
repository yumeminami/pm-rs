#!/usr/bin/env bash
# Source-backed offline components only. This feature has no feed/paper dependency.
set -euo pipefail
cd "$(dirname "$0")/.."
reports=$(mktemp -d)
trap 'rm -rf "$reports"' EXIT
cargo clippy --workspace --all-targets --features pm-engine/strategy --locked -- -D warnings
cargo test --workspace --features pm-engine/strategy --locked
cargo build -p pm-engine --features strategy --locked
python3 scripts/compare_strategy_model.py --binary target/debug/pm-engine --output "$reports/model-debug.json"
python3 scripts/compare_strategy_policy.py --binary target/debug/pm-engine --output "$reports/policy-debug.json"
python3 scripts/smoke_strategy_cli.py --binary target/debug/pm-engine
cargo test --release -p pm-oms --test strategy --test strategy_policy --locked
cargo build --release -p pm-engine --features strategy --locked
python3 scripts/compare_strategy_model.py --output "$reports/model-release.json"
python3 scripts/compare_strategy_policy.py --output "$reports/policy-release.json"
python3 scripts/smoke_strategy_cli.py
python3 - "$reports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
hashes = {}
for name in ("model", "policy"):
    debug = json.loads((root/f"{name}-debug.json").read_text())
    release = json.loads((root/f"{name}-release.json").read_text())
    for report in (debug, release): report.pop("engine_sha256")
    assert debug == release, name
    hashes[name] = debug["rust_output_sha256"]
print(json.dumps(dict(scope="strategy-debug-release-equivalence", identical=True, output_sha256=hashes)))
PY
if [[ -n ${PM_STRATEGY_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_STRATEGY_EVIDENCE_DIR"
    cp "$reports/"*.json "$PM_STRATEGY_EVIDENCE_DIR/"
fi
echo "ci_strategy.sh: ALL CHECKS PASSED (offline components, no strategy runtime)"
