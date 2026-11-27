import os
import re
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory


def git(*args, cwd=None):
    return subprocess.check_output(["git", *args], cwd=cwd)


def paths(*args):
    return [os.fsdecode(name) for name in git(*args).split(b"\0") if name]


def code(line):
    return bool(line.strip()) and not line.lstrip().startswith((b"//", b"#"))


def warn_size(path, lines):
    if sum(map(code, lines)) > 1000:
        print(f"warning: {path} exceeds 1000 code lines")
    # Estimate Rust function boundaries from closing braces at the declaration indent.
    if path.suffix != ".rs":
        return
    indent = None
    for number, line in enumerate(lines, 1):
        declaration = re.match(rb"^(\s*)(?:(?:pub(?:\([^)]*\))?|async|const|unsafe|extern)\s+)*fn\s+\w+", line)
        if declaration:
            start, indent, count = number, declaration[1], 0
        if indent is not None:
            count += code(line)
            if count == 101:
                print(f"warning: {path}:{start} function exceeds 100 code lines")
                indent = None
            elif line.rstrip() == indent + b"}" or (declaration and line.rstrip().endswith((b"}", b";"))):
                indent = None


def report(ref):
    base = git("merge-base", ref, "HEAD").decode().strip()
    changed = paths("diff", "--no-renames", "--name-only", "-z", base, "--")
    untracked = set(paths("ls-files", "--others", "--exclude-standard", "-z"))
    added = removed = 0
    print("added removed net file")
    for name in sorted(set(changed) | untracked):
        path = Path(name)
        if name.endswith(".md") or path.name == "Cargo.lock":
            continue
        data = path.read_bytes() if path.is_file() and not path.is_symlink() else b""
        lines = data.splitlines() if b"\0" not in data else []
        if name not in changed:
            plus, minus = sum(map(code, lines)), 0
        else:
            patch = git("--literal-pathspecs", "diff", "--no-renames", "--no-ext-diff",
                        "--no-textconv", "--no-color", "-U0", base, "--", name)
            plus = minus = 0
            in_hunk = False
            for line in patch.splitlines():
                if line.startswith(b"@@"):
                    in_hunk = True
                elif in_hunk and code(line[1:]):
                    plus += line.startswith(b"+")
                    minus += line.startswith(b"-")
            if name in untracked:
                plus += sum(map(code, lines))
        print(f"{plus} {minus} {plus - minus} {name}")
        warn_size(path, lines)
        added += plus
        removed += minus
    print(f"{added} {removed} {added - removed} TOTAL")
    return added - removed


def self_test():
    script = Path(__file__).resolve()
    with TemporaryDirectory() as directory:
        git("init", "-q", cwd=directory)
        git("-c", "user.name=R12", "-c", "user.email=r12@localhost", "commit",
            "--allow-empty", "--no-gpg-sign", "-qm", "base", cwd=directory)
        path = Path(directory) / "sample.rs"
        path.write_text("//! design\n  // detail\n# comment\n\n")
        git("add", "sample.rs", cwd=directory)
        for expected in (0, 1):
            if expected:
                with path.open("a") as out:
                    out.write("fn sample() {}\n")
            output = subprocess.check_output([sys.executable, script, "HEAD"], cwd=directory)
            assert output.splitlines()[-1].decode() == f"{expected} 0 {expected} TOTAL"
        path.write_text("".join(f"x{i}=1\n" for i in range(400)))
        limit = subprocess.run([sys.executable, script, "HEAD"], cwd=directory, capture_output=True)
        assert limit.returncode == 0
        assert limit.stdout.splitlines()[-1] == b"400 0 400 TOTAL"
        path.write_text("".join(f"x{i}=1\n" for i in range(401)))
        over = subprocess.run([sys.executable, script, "HEAD"], cwd=directory, capture_output=True)
        assert over.returncode == 1
        assert over.stdout.splitlines()[-1].decode().endswith(" 401 TOTAL")
    print("line count self-test passed")


if sys.argv[1:] == ["--self-test"]:
    self_test()
else:
    os.chdir(os.fsdecode(git("rev-parse", "--show-toplevel").rstrip(b"\n")))
    sys.exit(int(report(sys.argv[1] if len(sys.argv) > 1 else "origin/main") > 400))
