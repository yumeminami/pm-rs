#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

export PM_PAPER_PACK_SHA
PM_PAPER_PACK_SHA=$(git rev-parse HEAD)
cargo clippy -p pm-paper-pack --all-targets --features pm-paper-pack/live --offline --locked -- -D warnings
cargo test -p pm-strategy -p pm-paper-pack --features pm-paper-pack/live --offline --locked
cargo build --release -p pm-paper-pack --features pm-paper-pack/live --offline --locked

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
binary=${CARGO_TARGET_DIR:-target}/release/pm-paper-pack
python3 - "$work" <<'PY'
import json
import sys
from pathlib import Path

config = json.loads(Path("crates/pm-paper-pack/tests/fixtures/config.json").read_text())
# CI exercises a small recording on workers with varying free disk.
config["budgets"]["min_free_bytes"] = 0
config["replay_only"] = True
(Path(sys.argv[1]) / "config.json").write_text(json.dumps(config))
PY
"$binary" register deploy/paper/cards "$work/registry.jsonl" \
    --config "$work/config.json" --runtime-sha "$PM_PAPER_PACK_SHA" --out "$work/registered"
"$binary" replay "$work/config.json" crates/pm-paper-pack/tests/fixtures/events.jsonl "$work/state"
grep -rE '"kind":"Fill"' "$work/state/accounts/S002" >/dev/null
grep -rE '"kind":"GateReject"' "$work/state/accounts/S035" >/dev/null
scripts/check_paper_pack_graph.sh --self-test
scripts/check_paper_pack_graph.sh
scripts/card_hashes.sh
echo "ci_paper_pack.sh: ALL CHECKS PASSED"
