#!/usr/bin/env bash
# Paired recorded-input strategy owner: shared cash, execution, recovery, resimulation.
set -euo pipefail
cd "$(dirname "$0")/.."
reports=$(mktemp -d)
trap 'rm -rf "$reports"' EXIT
cargo clippy --workspace --all-targets --features pm-engine/paired-paper,pm-engine/paper --locked -- -D warnings
cargo test --workspace --features pm-engine/paired-paper,pm-engine/paper --locked
cargo build -p pm-engine --features paired-paper --locked
python3 scripts/smoke_paired.py --binary target/debug/pm-engine --output "$reports/debug.json"
cargo test --release -p pm-engine --lib --features paired-paper --locked
cargo test --release -p pm-ledger --test portfolio --locked
cargo build --release -p pm-engine --features paired-paper --locked
python3 scripts/smoke_paired.py --output "$reports/release.json"
python3 - "$reports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
debug, release = (json.loads((root/f"{p}.json").read_text()) for p in ("debug", "release"))
for report in (debug, release): report.pop("engine_sha256")
assert debug == release
print("paired debug/release states identical")
PY
cargo build -p pm-engine --features paired-paper,fault-injection --locked
python3 scripts/smoke_paired.py --binary target/debug/pm-engine --crash --output "$reports/crash.json"
if [[ -n ${PM_PAIRED_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_PAIRED_EVIDENCE_DIR"
    cp "$reports/"*.json "$PM_PAIRED_EVIDENCE_DIR/"
fi
echo "ci_paired.sh: ALL CHECKS PASSED (recorded inputs, uncalibrated)"
