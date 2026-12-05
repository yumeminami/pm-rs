#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

python3 - <<'PY'
import hashlib
import json
from pathlib import Path

for path in sorted(Path("deploy/paper/cards").glob("*.card.json")):
    card = json.loads(path.read_text(encoding="utf-8"))
    data = json.dumps(card, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    print(hashlib.sha256(data).hexdigest(), card["id"])
PY
