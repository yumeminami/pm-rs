#!/usr/bin/env bash
# Check every declared Cargo edge against the reviewed workspace layer table.
# Core is no_std, featureless and build-script free. Sign and stdio restrict
# imports; edge excludes program and test. Program and test may compose freely.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
python3 - "$repo" "$@" <<'PY'
import argparse
import json
import subprocess
import sys
from pathlib import Path

repo = Path(sys.argv.pop(1))
parser = argparse.ArgumentParser()
parser.add_argument("--root", type=Path)
parser.add_argument("--table", type=Path)
args = parser.parse_args()
if bool(args.root) != bool(args.table):
    parser.error("supply --root and --table together")
metadata = json.loads(subprocess.check_output([
    "cargo", "metadata", "--no-deps", "--format-version=1",
    "--offline" if args.root else "--locked",
], cwd=args.root or repo))
members = {p["name"]: p for p in metadata["packages"] if p["id"] in metadata["workspace_members"]}
layers = {}
errors = []
for number, line in enumerate((args.table or repo / "scripts/layers.txt").read_text().splitlines(), 1):
    fields = line.partition("#")[0].split()
    if not fields:
        continue
    if len(fields) != 2 or fields[1] not in {"core", "sign", "stdio", "edge", "program", "test"}:
        errors.append(f"invalid layer entry on line {number}: {line}")
        continue
    name, layer = fields
    if name in layers:
        errors.append(f"{name}: duplicate layer entry")
    layers[name] = layer
for name in sorted(layers.keys() - members.keys()):
    errors.append(f"{name}: table entry is not a workspace member")

for name, package in members.items():
    layer = layers.get(name)
    if layer is None:
        errors.append(f"{name}: workspace member missing from layer table")
        continue
    if layer == "core":
        lib = Path(package["manifest_path"]).parent / "src/lib.rs"
        if not lib.is_file() or "#![no_std]" not in lib.read_text().splitlines():
            errors.append(f"{name}: core src/lib.rs requires #![no_std]")
        if package["features"]:
            errors.append(f"{name}: core forbids features")
        if any("custom-build" in t["kind"] for t in package["targets"]):
            errors.append(f"{name}: core forbids custom-build targets")
    for dep in package["dependencies"]:
        target = dep["name"]
        kind = dep["kind"] or "normal"
        if layer == "core" and kind == "build":
            errors.append(f"{name}: core forbids build dependency {target}")
            continue
        if layer in {"program", "test"}:
            continue
        if target in members:
            member_dir = Path(members[target]["manifest_path"]).parent
            workspace_edge = dep["source"] is None and dep.get("path") == str(member_dir)
            allowed = workspace_edge and (
                layers.get(target) == "core" or
                (layer == "stdio" and layers.get(target) == "stdio") or
                (layer == "edge" and layers.get(target) not in {"program", "test"})
            )
        else:
            allowed = (layer == "edge" or
                       (layer == "sign" and target in {"k256", "sha3", "sha2", "hmac"}) or
                       (kind == "dev" and target in {"trybuild", "sha2"}))
        if not allowed:
            errors.append(f"{name}: {layer} forbids {kind} dependency {target}")
for error in errors:
    print(f"error: {error}", file=sys.stderr)
if errors:
    sys.exit(1)
print(f"layer checks: {len(members)} workspace members accepted")
PY
