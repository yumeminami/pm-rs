import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TICKET = re.compile(r"(?:\(#[0-9]+\)|\s+#[0-9]+\b)")
CODE = re.compile(
    r"(?:pub(?:\([^)]*\))?\s+)?(?:async\s+|unsafe\s+)?fn\s+\w+\s*[<(]"
    r"|(?:pub(?:\([^)]*\))?\s+)?(?:let|const|type|mod|enum|struct|use|impl)\s+"
    r"(?:mut\s+)?(?:[\w:]+(?:\s*$|\s*[:;=({<])|[<{])"
    r"|pub(?:\([^)]*\))?\s+(?:mod|enum|struct|use|const|type)\b"
    r"|(?:if|for|while|match|else|loop|unsafe)\b[^;]*\{"
    r"|return\b[^;]*;|[\w.]+(?:\[[^\]]+\])?\s*=(?!=).+;"
)


def reasons(lines):
    first = next((i for i, line in enumerate(lines, 1) if line.strip()), 1)
    if not lines or not lines[first - 1].lstrip().startswith("//!"):
        yield first, "missing //! header"
    for i, line in enumerate(lines, 1):
        for marker in re.finditer(r"\b(?:TODO|FIXME)\b", line):
            if not TICKET.match(line, marker.end()):
                yield i, f"{marker.group()} needs a ticket"
        comment = re.match(r"\s*//(?![!/])\s*(.*)", line)
        if comment and CODE.match(comment[1]):
            yield i, "commented-out code"


def self_test():
    cases = [
        ("fn main() {}", [(1, "missing //! header")]),
        ("//! TODO later", [(1, "TODO needs a ticket")]),
        ("//! ok\n// fn old() {}", [(2, "commented-out code")]),
        ("//! ok\n// let old = 1;", [(2, "commented-out code")]),
        ("//! ok\n// use one record per call.\n// TODO(#12) FIXME #13", []),
    ]
    rejected = controls = 0
    for content, expected in cases:
        actual = list(reasons(content.splitlines()))
        assert actual == expected
        rejected += bool(actual)
        controls += not actual
    assert rejected == 4 and controls == 1
    print("design comments self-test passed")


if sys.argv[1:] == ["--self-test"]:
    self_test()
else:
    files = subprocess.check_output(["git", "ls-files", "-coz", "--exclude-standard",
                                     "--", "crates/**/*.rs"], cwd=ROOT)
    failed = False
    for name in files.split(b"\0"):
        rel = Path(os.fsdecode(name))
        path = ROOT / rel
        if not name or not path.is_file() or "/tests/ui/" in rel.as_posix():
            continue
        for number, reason in reasons(path.read_text().splitlines()):
            print(f"error: {rel}:{number}: {reason}")
            failed = True
    sys.exit(int(failed))
