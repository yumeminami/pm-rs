#!/usr/bin/env bash
# Check every declared Cargo edge against the reviewed workspace layer table.
# Core is no_std, featureless and build-script free. Sign and stdio restrict
# imports; edge excludes program and test. Program and test may compose freely.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
python3 - "$repo" "$@" <<'PY'
import argparse
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

repo = Path(sys.argv.pop(1))
parser = argparse.ArgumentParser()
parser.add_argument("--root", type=Path)
parser.add_argument("--table", type=Path)
parser.add_argument("--print-core", action="store_true")
args = parser.parse_args()
if bool(args.root) != bool(args.table):
    parser.error("supply --root and --table together")
root = (args.root or repo).resolve()
try:
    with (args.table or root / "scripts/layers.txt").open(encoding="utf-8", newline="") as table:
        lines = table.read().split("\n")
    with (root / "Cargo.toml").open("rb") as manifest:
        workspace = tomllib.load(manifest)
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--no-deps", "--format-version=1", "--offline" if args.root else "--locked",
    ], cwd=root))
except (OSError, ValueError, subprocess.CalledProcessError) as error:
    sys.exit(f"error: {error}")
members = {p["name"]: p for p in metadata["packages"] if p["id"] in metadata["workspace_members"]}
member_dirs = {name: str(Path(p["manifest_path"]).parent) for name, p in members.items()}
layers = {}
errors = []
registry = "registry+https://github.com/rust-lang/crates.io-index"
for patches in workspace.get("patch", {}).values():
    if any(name == "sha2" or (isinstance(spec, dict) and spec.get("package") == "sha2")
           for name, spec in patches.items()):
        errors.append("pm-codec: core forbids a [patch] entry for sha2")
        break
for spec in workspace.get("replace", {}):
    if re.search(r"(?:^|#)sha2(?:[:@]|$)", spec) or re.search(r"/sha2#[0-9]", spec):
        errors.append("pm-codec: core forbids a [replace] entry for sha2")
        break
for number, line in enumerate(lines, 1):
    if "\r" in line:
        errors.append(f"invalid layer entry on line {number}: {line!r}")
        continue
    if not line or line.startswith("#"):
        continue
    if not re.fullmatch(r"[A-Za-z0-9_-]+ (core|sign|stdio|edge|program|test)", line):
        errors.append(f"invalid layer entry on line {number}: {line!r}")
        continue
    name, layer = line.split(" ")
    if name in layers:
        errors.append(f"{name}: duplicate layer entry")
    layers[name] = layer
for name in sorted(layers.keys() - members.keys()):
    errors.append(f"{name}: table entry is not a workspace member")

for name, package in members.items():
    layer = layers.get(name)
    if layer is None:
        errors.append(f"{name}: workspace member missing from layer table")
        dependencies = {dep["name"] for dep in package["dependencies"]
                        if dep.get("path") and dep["path"] == member_dirs.get(dep["name"])}
        for target in sorted(dependencies):
            errors.append(f"{name}: unclassified member depends on workspace crate {target}")
        continue
    if layer == "core":
        directory = Path(package["manifest_path"]).parent
        if directory != root / "crates" / name:
            errors.append(f"{name}: core crate must live at crates/{name}")
        targets = package["targets"]
        if sum(t["kind"] == t["crate_types"] == ["lib"] and
               Path(t["src_path"]) == directory / "src/lib.rs" for t in targets) != 1:
            errors.append(f"{name}: core requires exactly one lib target at src/lib.rs")
        forbidden = {"bin", "example", "proc-macro", "cdylib", "dylib", "staticlib", "custom-build"}
        for kind in sorted({kind for t in targets for kind in t["kind"]} & forbidden):
            errors.append(f"{name}: core forbids {kind} targets")
        if package["features"]:
            errors.append(f"{name}: core forbids features")
    for dep in package["dependencies"]:
        target = dep["name"]
        kind = dep["kind"] or "normal"
        if layer == "core" and kind == "build":
            errors.append(f"{name}: core forbids build dependency {target}")
            continue
        if layer in {"program", "test"}:
            continue
        if (layer == "core" and name == "pm-codec" and kind == "normal" and target == "sha2"
              and not dep["optional"] and dep["target"] is None):
            if dep.get("source") != registry:
                errors.append(f"{name}: core requires sha2 from {registry}")
            if dep["req"] != "=0.11.2":
                errors.append(f"{name}: core requires sha2 pinned to =0.11.2")
            if dep["uses_default_features"]:
                errors.append(f"{name}: core requires sha2 with default-features = false")
            if dep["features"]:
                errors.append(f"{name}: core requires sha2 without extra features")
            continue
        if target in members:
            workspace_edge = dep.get("path") == member_dirs[target]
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
if args.print_core:
    for name in sorted(layers):
        if layers[name] == "core":
            print(f"crates/{name}/src")
else:
    print(f"layer checks: {len(members)} workspace members accepted")
PY
