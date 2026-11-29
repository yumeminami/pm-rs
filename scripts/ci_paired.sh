#!/usr/bin/env bash
# Paired recorded-input strategy owner: shared cash, execution, recovery, resimulation.
set -euo pipefail
cd "$(dirname "$0")/.."
log_stress=${PM_PAIRED_LOG_STRESS:-0}
case "$log_stress" in
    0|1) ;;
    *) echo "PM_PAIRED_LOG_STRESS must be 0 or 1" >&2; exit 2 ;;
esac
reports=$(mktemp -d)
trap 'rm -rf "$reports"' EXIT
python3 -m unittest discover -s scripts -p test_recorded_strategy.py -v
cargo clippy --workspace --all-targets --features pm-engine/paired-paper,pm-engine/paper --locked -- -D warnings
cargo test --workspace --features pm-engine/paired-paper,pm-engine/paper --locked
cargo build -p pm-engine --features paired-paper --locked
python3 scripts/smoke_paired.py --binary target/debug/pm-engine --output "$reports/debug.json"
python3 scripts/smoke_paired_parameters.py --binary target/debug/pm-engine --output "$reports/parameters-debug.json"
python3 scripts/smoke_paired_budget.py --binary target/debug/pm-engine --output "$reports/budget-debug.json"
python3 scripts/smoke_paired_audit.py --binary target/debug/pm-engine --output "$reports/audit-debug.json"
python3 scripts/smoke_public_resolution.py --binary target/debug/pm-engine --output "$reports/resolution-debug.json"
python3 scripts/smoke_paired_retention.py --binary target/debug/pm-engine --output "$reports/retention-debug.json"
python3 scripts/smoke_paired_archive.py --binary target/debug/pm-engine --output "$reports/archive-debug.json"
if [[ $log_stress == 1 ]]; then
    python3 scripts/smoke_paired_log.py --binary target/debug/pm-engine --output "$reports/log-debug.json"
fi
cargo test --release -p pm-engine --lib --features paired-paper --locked
cargo test --release -p pm-ledger --test portfolio --locked
cargo build --release -p pm-engine --features paired-paper --locked
python3 scripts/smoke_paired.py --output "$reports/release.json"
python3 scripts/smoke_paired_parameters.py --binary target/release/pm-engine --output "$reports/parameters-release.json"
python3 scripts/smoke_paired_budget.py --binary target/release/pm-engine --output "$reports/budget-release.json"
python3 scripts/smoke_paired_audit.py --binary target/release/pm-engine --output "$reports/audit-release.json"
python3 scripts/smoke_public_resolution.py --binary target/release/pm-engine --output "$reports/resolution-release.json"
python3 scripts/smoke_paired_retention.py --output "$reports/retention-release.json"
python3 scripts/smoke_paired_archive.py --output "$reports/archive-release.json"
cargo test --release -p pm-journal --lib --test segmented_kill --locked
if [[ $log_stress == 1 ]]; then
    python3 scripts/smoke_paired_log.py --output "$reports/log-release.json"
fi
python3 - "$reports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
debug, release = (json.loads((root/f"{p}.json").read_text()) for p in ("debug", "release"))
for report in (debug, release): report.pop("engine_sha256")
assert debug == release
print("paired debug/release states identical")
parameters = [json.loads((root/f"parameters-{p}.json").read_text()) for p in ("debug", "release")]
for report in parameters: report.pop("engine_sha256")
assert parameters[0] == parameters[1]
print("effective parameter debug/release states identical")
budget = [json.loads((root/f"budget-{p}.json").read_text()) for p in ("debug", "release")]
for report in budget: report.pop("engine_sha256")
assert budget[0] == budget[1]
print("cash-budget paired debug/release states identical")
audit = [json.loads((root/f"audit-{p}.json").read_text()) for p in ("debug", "release")]
for report in audit: report.pop("engine_sha256")
assert audit[0] == audit[1]
print("paired audit debug/release observations identical")
resolution = [json.loads((root/f"resolution-{p}.json").read_text()) for p in ("debug", "release")]
for report in resolution: report.pop("engine_sha256")
assert resolution[0] == resolution[1]
print("public resolution debug/release states identical")
retention = [json.loads((root/f"retention-{p}.json").read_text()) for p in ("debug", "release")]
for report in retention: report.pop("engine_sha256")
assert retention[0] == retention[1]
print("paired order retention debug/release states identical")
archive = [json.loads((root/f"archive-{p}.json").read_text()) for p in ("debug", "release")]
for report in archive:
    report.pop("engine_sha256")
    report.pop("measurements")
assert archive[0] == archive[1]
print("paired market archive debug/release states identical")
if (root/"log-debug.json").exists():
    reports = [json.loads((root/f"log-{p}.json").read_text()) for p in ("debug", "release")]
    for report in reports:
        for key in ("binary_sha256", "elapsed_s", "platform"): report.pop(key)
    assert reports[0] == reports[1]
    print("paired segmented log debug/release states identical")
PY
cargo build -p pm-engine --features paired-paper,fault-injection --locked
python3 scripts/smoke_paired.py --binary target/debug/pm-engine --crash --output "$reports/crash.json"
python3 scripts/smoke_paired_budget.py --binary target/debug/pm-engine --crash --output "$reports/budget-crash-debug.json"
python3 scripts/smoke_paired_retention.py --binary target/debug/pm-engine --crash --output "$reports/retention-crash.json"
python3 scripts/smoke_paired_archive.py --binary target/debug/pm-engine --crash --output "$reports/archive-crash.json"
if [[ $log_stress == 1 ]]; then
    python3 scripts/smoke_paired_log.py --binary target/debug/pm-engine --crash --output "$reports/log-crash.json"
fi
cargo build --release -p pm-engine --features paired-paper,fault-injection --locked
python3 scripts/smoke_paired_budget.py --binary target/release/pm-engine --crash --output "$reports/budget-crash-release.json"
python3 - "$reports" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
reports = [json.loads((root/f"budget-crash-{p}.json").read_text()) for p in ("debug", "release")]
for report in reports: report.pop("engine_sha256")
assert reports[0] == reports[1]
print("cash-budget paired SIGKILL debug/release states identical")
PY
if [[ -n ${PM_PAIRED_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_PAIRED_EVIDENCE_DIR"
    cp "$reports/"*.json "$PM_PAIRED_EVIDENCE_DIR/"
fi
echo "ci_paired.sh: ALL CHECKS PASSED (recorded inputs, uncalibrated)"
