#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# TODO(M2-1): Switch to the exact plan 3.2 four-root count when all binaries exist.
report=$(cargo metadata --format-version 1 --locked | python3 -c '
from pathlib import Path
import json
import sys

metadata = json.load(sys.stdin)
members = set(metadata["workspace_members"])
packages = {p["id"]: p for p in metadata["packages"]}
def third_party(package):
    return package["source"] is not None or not Path(package["manifest_path"]).is_relative_to(metadata["workspace_root"])

names = {packages[key]["name"] for key in members}
roots = ["pm-engine", "pm-ctl", "pm-kill", "pm-recorder"]
print("Missing release roots:", ", ".join(name for name in roots if name not in names) or "none")
direct = {
    dep["pkg"]
    for node in metadata["resolve"]["nodes"] if node["id"] in members
    for dep in node["deps"] if third_party(packages[dep["pkg"]])
    if any(kind["kind"] is None for kind in dep["dep_kinds"])
}
print(len(direct))
')
echo "${report%$'\n'*}"
direct=${report##*$'\n'}
echo "R2 scope: whole workspace normal-edge graph (release graph superset)"
tree=$(cargo tree --workspace -e normal --target x86_64-unknown-linux-gnu --prefix none --locked |
    sed 's/ (\*)//' | sort -u)
read -r total third_party < <(awk -v repo="$(pwd -P)" '
    NF {total++; if (!index($0, "(" repo "/") && !index($0, "(" repo ")")) external++}
    END {print total+0, external+0}
' <<<"$tree")
echo "Direct third-party: $direct / 16 (ours)"
echo "Plan 3.2 tree (including workspace packages): $total / 100 (ours)"
echo "Third-party packages in that tree: $third_party"
if ((direct > 16 || total > 100)); then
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
