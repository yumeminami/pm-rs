"""Check lint inheritance and the production build of workspace libraries."""
import argparse
import json
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

root = Path(__file__).resolve().parent.parent


def manifest(path):
    with path.open("rb") as source:
        return tomllib.load(source)


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--release", action="store_true")
parser.add_argument("crates", nargs="*")
args = parser.parse_args()
try:
    paths = subprocess.check_output([root / "scripts/check_layers.sh", "--print-core"], text=True)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version=1", "--locked"], cwd=root
    ))
except (OSError, ValueError, subprocess.CalledProcessError) as error:
    sys.exit(f"error: {error}")
core = {Path(path).parent.name for path in paths.splitlines()}
members = []
for package in metadata["packages"]:
    if package["id"] in metadata["workspace_members"]:
        members.append(package["name"])
        path = Path(package["manifest_path"])
        if manifest(path).get("lints", {}).get("workspace") is not True:
            sys.exit(f"error: {path} must inherit workspace lints")

rules = manifest(root / "Cargo.toml")["workspace"]["lints"]["clippy"]
protected = [name for name, level in rules.items() if level == "deny"]
protected.extend(["disallowed_methods", "disallowed_macros", "disallowed_types"])
# The pinned compiler resolves constants and expands macros before MIR.
# Borrowed operands and generic shifts lower to operator trait calls.
shift = re.compile(
    r'^\s*[^"=]+ = (?:Sh[lr]\(|<.* as (?:[\w:]+::)?Sh[lr](?:Assign)?'
    r"(?:<.*>)?>::sh[lr](?:_assign)?\().*?, (?:move|copy) "
)
shift_item = re.compile(r"as (?:[\w:]+::)?Sh[lr](?:Assign)?(?:<[^>]*>)?>::sh[lr](?:_assign)?\b")


def check_sources(crate, mir):
    # Select the dependency rule for this build's unique MIR output.
    deps = Path(metadata["target_directory"]) / ("release" if args.release else "debug") / "deps"
    crate_dir = root / "crates" / crate
    config = {root / "Cargo.toml", crate_dir / "clippy.toml"}
    prefix = f"{mir}: "
    for dep_info in deps.glob(crate.replace("-", "_") + "-*.d"):
        for line in dep_info.read_text().split("\n"):
            if not line.startswith(prefix):
                continue
            for name in re.split(r"(?<!\\) ", line[len(prefix):]):
                source = (root / name.replace(r"\ ", " ")).resolve()
                if source in config or source.is_relative_to(sysroot):
                    continue
                if not source.is_relative_to(crate_dir / "src") or source.suffix != ".rs":
                    sys.exit(f"error: compiled source outside src in {crate}: {source}")
            return
    sys.exit(f"error: missing dep-info for {crate} MIR")


sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], cwd=root, text=True).strip()).resolve()

# Forbid overrides only in the production build. Test modules inherit deny.
for crate in args.crates or members:
    lints = [*protected, "float_arithmetic"] if crate in core else protected
    with tempfile.TemporaryDirectory() as tmp:
        mir = Path(tmp) / "lib.mir"
        # MIR emission needs compiled dependencies for generic calls such as Sha256::digest.
        result = subprocess.run([
            "cargo", "rustc", "--config", 'build.rustc-workspace-wrapper="clippy-driver"',
            *(["--release"] if args.release else []), "--locked", "-p", crate, "--lib", "--",
            "-Dwarnings", *(f"-Fclippy::{name}" for name in lints), f"--emit=mir={mir}",
        ], cwd=root)
        if result.returncode:
            sys.exit(result.returncode)
        if crate in core:
            check_sources(crate, mir)
        function = "constant initializer"
        for line in mir.read_text().splitlines():
            if line.startswith("fn "):
                function = line.split("(", 1)[0]
            if shift.search(line) or shift_item.search(line):
                sys.exit(f"error: variable shift in {crate} {function}: {line.strip()}")
