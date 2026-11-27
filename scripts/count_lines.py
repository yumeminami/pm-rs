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


PROD, TEST = 0, 1
HUNK = re.compile(rb"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


def categories(path, lines):
    in_tests = "tests" in path.parts[:-1]
    pending_module = False
    module_indent = fence = None
    for line in lines:
        stripped = line.strip()
        if path.suffix == ".rs":
            doc = re.match(rb"^\s*(///(?!/)|//!)( ?)(.*)$", line)
            if doc:
                content = doc[3].strip()
                ticks = re.match(rb"^`{3,}", content)
                if fence and content == b"`" * len(content) and len(content) >= fence:
                    fence = None
                elif fence:
                    yield TEST if content else None
                    continue
                elif ticks:
                    fence = len(ticks[0])
                yield None
                continue
            fence = None
            if not stripped or stripped.startswith(b"//"):
                yield None
                continue
            if module_indent is not None:
                indent = len(line) - len(line.lstrip())
                if indent <= module_indent:
                    closer = indent == module_indent and re.fullmatch(rb"}\s*(?://.*)?", stripped)
                    module_indent = None
                    yield (TEST if in_tests or closer else PROD) if code(line) else None
                    continue
            else:
                if stripped == b"#[cfg(test)]":
                    pending_module = True
                elif pending_module and not re.fullmatch(rb"#\[.*\]", stripped):
                    module = re.fullmatch(rb"(\s*)mod\s+\w+\s*\{\s*(?://.*)?", line)
                    module_indent = len(module[1]) if module else None
                    pending_module = False
        yield (TEST if in_tests or module_indent is not None else PROD) if code(line) else None


def count_range(counts, categories, start, length):
    for category in categories[start - 1:start - 1 + length]:
        if category is not None:
            counts[category] += 1


def summary(added, removed):
    return f"{added} {removed} {added - removed}"


def report(ref):
    base = git("merge-base", ref, "HEAD").decode().strip()
    changed = set(paths("diff", "--no-renames", "--name-only", "-z", base, "--"))
    untracked = set(paths("ls-files", "--others", "--exclude-standard", "-z"))
    added, removed = [0, 0], [0, 0]
    print("prod+ prod- prod= test+ test- test= file")
    for name in sorted(changed | untracked):
        path = Path(name)
        if name.endswith(".md") or path.name == "Cargo.lock":
            continue
        data = path.read_bytes() if path.is_file() and not path.is_symlink() else b""
        lines = data.splitlines() if b"\0" not in data else []
        new = list(categories(path, lines))
        plus, minus = [0, 0], [0, 0]
        if name in changed:
            if path.is_symlink():
                new = list(categories(path, os.fsencode(os.readlink(path)).splitlines()))
            patch = git("--literal-pathspecs", "diff", "--no-renames", "--no-ext-diff",
                        "--no-textconv", "--no-color", "-U0", base, "--", name)
            old = None
            for header in patch.split(b"\n"):
                hunk = HUNK.match(header)
                if hunk:
                    before, deleted, after, inserted = map(int, hunk.groups(default=b"1"))
                    if deleted:
                        if old is None:
                            old = list(categories(path, git("show", f"{base}:{name}").splitlines()))
                        count_range(minus, old, before, deleted)
                    count_range(plus, new, after, inserted)
        if name in untracked:
            count_range(plus, list(categories(path, lines)), 1, len(lines))
        print(summary(plus[PROD], minus[PROD]), summary(plus[TEST], minus[TEST]), name)
        warn_size(path, lines)
        for category in (PROD, TEST):
            added[category] += plus[category]
            removed[category] += minus[category]
    for category, label in ((PROD, "PRODUCTION"), (TEST, "TESTS")):
        print(summary(added[category], removed[category]), label)
    print(summary(sum(added), sum(removed)), "TOTAL")
    print("R12 is advisory: production and test counts are a review hint, not a gate.")
    for category, label in ((PROD, "production"), (TEST, "tests")):
        net = added[category] - removed[category]
        if net > 400:
            print(f"warning: R12 {label} net {net} is over 400; consider splitting by complete behaviour")


def self_test():
    command = [sys.executable, Path(__file__).resolve(), "HEAD"]
    with TemporaryDirectory() as directory:
        root = Path(directory)
        git("init", "-q", cwd=root)
        git("-c", "user.name=R12", "-c", "user.email=r12@localhost", "commit",
            "--allow-empty", "--no-gpg-sign", "-qm", "base", cwd=root)
        src = root / "src/sample.rs"
        test = root / "crates/x/tests/t.rs"
        src.parent.mkdir()
        test.parent.mkdir(parents=True)
        src.write_text("fn sample() {\n    work();\n}\n")
        test.write_text("fn first() {}\nfn second() {}\n")
        lines = subprocess.check_output(command, cwd=root, text=True).splitlines()
        assert "3 0 3 PRODUCTION" in lines and "2 0 2 TESTS" in lines, lines
        assert not any(line.startswith("warning:") for line in lines), lines
        src.write_text("const _: () = ();\n" * 500)
        test.write_text("const _: () = ();\n" * 450)
        lines = subprocess.check_output(command, cwd=root, text=True).splitlines()
        for label, net in (("production", 500), ("tests", 450)):
            assert f"warning: R12 {label} net {net} is over 400; consider splitting by complete behaviour" in lines, lines
    print("line count self-test passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        os.chdir(os.fsdecode(git("rev-parse", "--show-toplevel").rstrip(b"\n")))
        report(sys.argv[1] if len(sys.argv) > 1 else "origin/main")
