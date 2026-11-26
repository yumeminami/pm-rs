#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# TODO(M2-1): Switch to the exact plan 3.2 four-root count when all binaries exist.
report=$(cargo metadata --format-version 1 --locked | python3 -c '
import json
import sys

metadata = json.load(sys.stdin)
members = set(metadata["workspace_members"])
packages = {p["id"]: p for p in metadata["packages"]}
names = {packages[key]["name"] for key in members}
roots = ["pm-engine", "pm-ctl", "pm-kill", "pm-recorder"]
print("Missing release roots:", ", ".join(name for name in roots if name not in names) or "none")
direct = {
    dep["pkg"]
    for node in metadata["resolve"]["nodes"] if node["id"] in members
    for dep in node["deps"] if packages[dep["pkg"]]["source"] is not None
    if any(kind["kind"] is None for kind in dep["dep_kinds"])
}
print(len(direct))
')
echo "${report%$'\n'*}"
direct=${report##*$'\n'}
echo "R2 scope: whole workspace normal-edge graph (release graph superset)"
transitive=$(cargo tree --workspace -e normal --target x86_64-unknown-linux-gnu --prefix none --locked |
    sed 's/ (\*)//' | sort -u | awk 'NF && !index($0, "(/") {count++} END {print count+0}')
echo "Direct third-party: $direct / 16 (ours)"
echo "Transitive third-party: $transitive / 100 (ours)"
if ((direct > 16 || transitive > 100)); then
    exit 1
fi

if result=$(LC_ALL=C cargo tree --workspace -i aws-lc-rs --locked 2>&1); then
    echo "Forbidden package aws-lc-rs found" >&2
    exit 1
elif [[ $result != *"package ID specification \`aws-lc-rs\` did not match any packages"* ]]; then
    echo "$result" >&2
    exit 1
fi
echo "aws-lc-rs: absent"
