"""Check lint inheritance and the production build of the three M0 libraries."""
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


metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--no-deps", "--format-version=1", "--locked"], cwd=root
))
for package in metadata["packages"]:
    if package["id"] in metadata["workspace_members"]:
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

# Forbid overrides only in the production build. Test modules inherit deny.
for crate in sys.argv[1:] or ["pm-types", "pm-codec", "pm-journal"]:
    lints = protected if crate == "pm-journal" else [*protected, "float_arithmetic"]
    with tempfile.TemporaryDirectory() as tmp:
        mir = Path(tmp) / "lib.mir"
        result = subprocess.run([
            "cargo", "clippy", "--locked", "-p", crate, "--lib", "--",
            "-Dwarnings", *(f"-Fclippy::{name}" for name in lints), f"--emit=mir={mir}",
        ], cwd=root)
        if result.returncode:
            sys.exit(result.returncode)
        function = "constant initializer"
        for line in mir.read_text().splitlines():
            if line.startswith("fn "):
                function = line.split("(", 1)[0]
            if shift.search(line):
                sys.exit(f"error: variable shift in {crate} {function}: {line.strip()}")
