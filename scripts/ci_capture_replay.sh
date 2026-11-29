#!/usr/bin/env bash
# Keep Cargo and the timing-sensitive loopback capture sequential.
set -euo pipefail
cd "$(dirname "$0")/.."
reports=$(mktemp -d)
trap 'rm -rf "$reports"' EXIT
python3 scripts/test_capture_projection.py
cargo clippy -p pm-engine --all-targets --all-features --locked -- -D warnings
for profile in debug release; do
    flags=()
    if [[ $profile == release ]]; then flags+=(--release); fi
    cargo test -p pm-engine --all-features --locked line_input "${flags[@]}"
    cargo build -p pm-engine --features paired-paper --locked "${flags[@]}"
done
cargo build -p pm-recorder --features capture --release --locked
python3 scripts/smoke_capture_replay.py --recorder target/release/pm-recorder \
    --engine target/debug/pm-engine --engine target/release/pm-engine --output "$reports/run"
python3 scripts/replay_capture.py fixtures/capture-replay/capture \
    --parameters fixtures/capture-replay/parameters.json --output "$reports/frozen" --diagnostic
python3 - "$reports/frozen/result.json" <<'PY'
import json
from pathlib import Path
import sys
actual = json.loads(Path(sys.argv[1]).read_text())
expected = json.loads(Path('fixtures/capture-replay/expected.json').read_text())
assert actual['state_sha256'] == expected['state_sha256']
assert actual['counts'] == expected['counts']
PY
if [[ -n ${PM_CAPTURE_REPLAY_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_CAPTURE_REPLAY_EVIDENCE_DIR"
    cp "$reports/run/summary.json" "$PM_CAPTURE_REPLAY_EVIDENCE_DIR/"
fi
echo 'ci_capture_replay.sh: passed (synthetic data, uncalibrated fills)'
