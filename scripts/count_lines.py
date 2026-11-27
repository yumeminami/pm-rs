import argparse
import json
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
JUSTIFICATION = "R12-tests-justification:"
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


def pr_body(file, parser):
    try:
        if file is not None:
            return file.read_text(encoding="utf-8")
        if "R12_PR_BODY" in os.environ:
            return os.environ["R12_PR_BODY"]
        event = Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8")
        body = json.loads(event)["pull_request"]["body"]
        return body if isinstance(body, str) else ""
    except FileNotFoundError:
        if file is not None:
            parser.error(f"PR body file does not exist: {file}")
    except (OSError, KeyError, TypeError, ValueError):
        pass
    return ""


def verdict(prod, tests, body):
    if prod > 400:
        return 1, "FAIL: production net exceeds 400"
    if tests > 430:
        return 1, "FAIL: test net exceeds 430"
    if tests <= 400:
        return 0, "PASS: production and tests are each within 400"
    if body is None:
        return 0, "PASS: test net within 401..430 on a non-PR event"
    if any(line.startswith(JUSTIFICATION) and line[len(JUSTIFICATION):].strip()
           for line in body.splitlines()):
        return 0, "PASS: test net within 401..430 with justification"
    return 1, f"FAIL: add a PR body line starting with {JUSTIFICATION} followed by a reason"


def summary(added, removed):
    return f"{added} {removed} {added - removed}"


def report(ref, body):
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
    status, message = verdict(added[PROD] - removed[PROD], added[TEST] - removed[TEST], body)
    print(message)
    for category, label in ((PROD, "PRODUCTION"), (TEST, "TESTS")):
        print(summary(added[category], removed[category]), label)
    print(summary(sum(added), sum(removed)), "TOTAL")
    return status


def self_test():
    script = Path(__file__).resolve()
    with TemporaryDirectory() as directory:
        root = Path(directory) / "repo"
        root.mkdir()
        git("init", "-q", cwd=root)

        def commit():
            git("-c", "user.name=R12", "-c", "user.email=r12@localhost", "commit",
                "--allow-empty", "--no-gpg-sign", "-qm", "base", cwd=root)

        def check(status, prod, tests, *args, ref="HEAD", removed_tests=0, **env):
            clean = {k: v for k, v in os.environ.items() if k not in ("GITHUB_EVENT_NAME", "GITHUB_EVENT_PATH", "R12_PR_BODY")}
            result = subprocess.run([sys.executable, script, ref, *args], cwd=root,
                                    env={**clean, **env}, capture_output=True, text=True)
            expected = [summary(prod, 0) + " PRODUCTION", summary(tests, removed_tests) + " TESTS",
                        summary(prod + tests, removed_tests) + " TOTAL"]
            assert (result.returncode, result.stdout.splitlines()[-3:]) == (status, expected), result

            event = env.get("GITHUB_EVENT_NAME")
            notices = [line for line in result.stdout.splitlines() if line.startswith("R12: event ")]
            expected_notice = (f"R12: event {event} has no PR body; the 401-430 test allowance was enforced "
                               "at pull_request time, so only production > 400 and tests > 430 are checked here.")
            assert notices == ([expected_notice] if event and event != "pull_request" else []), result

        def sample(size):
            return "".join(f"x{i}=1\n" for i in range(size))

        commit()
        src = root / "src/sample.rs"
        src.parent.mkdir()
        comments = "//! design\n  // detail\n# comment\n\n"
        src.write_text(comments)
        git("add", "src", cwd=root)
        check(0, 0, 0)
        src.write_text(comments + "fn sample() {}\n")
        check(0, 1, 0)
        for size in (400, 401):
            src.write_text(sample(size))
            check(int(size > 400), size, 0)

        src.write_text("")
        test = root / "crates/x/tests/common/mod.rs"
        test.parent.mkdir(parents=True)
        body = Path(directory) / "body"
        body.write_text(JUSTIFICATION + " coverage\n")
        for size in (400, 420, 430, 431):
            test.write_text(sample(size))
            check(int(size > 400), 0, size)
            check(int(size > 430), 0, size, "--pr-body", body)
        test.write_text(sample(420))
        for invalid in (JUSTIFICATION.lower() + " x", " " + JUSTIFICATION + " x", JUSTIFICATION + " \t"):
            check(1, 0, 420, R12_PR_BODY=invalid)
        for value in ("details\n" + JUSTIFICATION + " x\n", None):
            body.write_text(json.dumps({"pull_request": {"body": value}}))
            check(int(value is None), 0, 420, GITHUB_EVENT_PATH=str(body))

        dispatch = {"GITHUB_EVENT_NAME": "workflow_dispatch"}
        check(0, 0, 420, **dispatch)
        check(1, 0, 420, GITHUB_EVENT_NAME="pull_request")
        body.write_text(json.dumps({"pull_request": {"body": JUSTIFICATION + " coverage"}}))
        check(0, 0, 420, GITHUB_EVENT_NAME="pull_request", GITHUB_EVENT_PATH=str(body))
        test.write_text(sample(431))
        check(1, 0, 431, **dispatch)
        test.write_text("")
        src.write_text(sample(401))
        check(1, 401, 0, **dispatch)
        src.write_text(sample(300))
        test.write_text(sample(380))
        check(0, 300, 380)
        test.unlink()
        opener = "#[cfg(test)]\n\n// note\n#[allow(dead_code)]\nmod tests {\n"
        for contents, prod, tests in (
            ("    fn test() {}\n} // tests\n" + sample(3), 3, 3),
            ("    call();\n" * 380 + "} // tests\n" + sample(401), 401, 382),
            ("    call();\nlost_sync();\n    after();\n", 2, 2),
            ('    let raw = r#"\n}\n    "#;\n    after();\n}\n', 3, 3),
            ("    #[cfg(test)]\n    mod inner {\n        call();\n    }\n    after();\n}\n", 0, 6),
        ):
            src.write_text(opener + contents)
            check(int(prod > 400), prod, tests)
        for attr in ("// #[cfg(test)]", "#[cfg(not(test))]", "#[cfg(all(test, unix))]"):
            src.write_text(attr + "\nmod tests {\n    call();\n}\n")
            check(0, 3, 0)
        src.write_text("#[cfg(not(test))] mod tests {\n    call();\n}\n"
                       "#[cfg(test)] mod t {\n    call();\n}\n#[cfg(test)]\nmod t { call(); }\n")
        check(0, 5, 0)
        for info in ("", "compile_fail,E0599"):
            src.write_text(f"/// prose\n/// ```{info}\n/// # hidden\n/// second\n/// third\n/// ```\n")
            check(0, 0, 3)
        src.write_text("#[cfg(test)]\nmod external;\n#[cfg(test)]\n#[allow(dead_code)]\n"
                       "mod tests {\n    fn test() {}\n}\nfn after() {}\n")
        check(0, 2, 3)
        git("add", "src", cwd=root)
        commit()
        src.write_text(src.read_text().replace("    fn test() {}\n", ""))
        check(0, 0, 0, removed_tests=1)
        src.write_bytes(git("show", "HEAD:src/sample.rs", cwd=root))
        base = git("rev-parse", "HEAD", cwd=root).decode().strip()
        main = git("branch", "--show-current", cwd=root).decode().strip()
        git("checkout", "-qb", "allowance-change", cwd=root)
        test.write_text(sample(420))
        git("add", "crates", cwd=root)
        commit()
        check(1, 0, 420, ref=base)
        git("checkout", "-q", main, cwd=root)
        git("merge", "--ff-only", "allowance-change", cwd=root)
        git("update-ref", "refs/remotes/origin/main", "HEAD", cwd=root)
        check(0, 0, 0, ref="origin/main")
        check(0, 0, 0, ref="origin/main", GITHUB_EVENT_NAME="push")
        check(0, 0, 420, ref=base, GITHUB_EVENT_NAME="push")
    print("line count self-test passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        parser = argparse.ArgumentParser()
        parser.add_argument("ref", nargs="?", default="origin/main")
        parser.add_argument("--pr-body", type=Path)
        args = parser.parse_args()
        event = os.environ.get("GITHUB_EVENT_NAME")
        if event is not None and event != "pull_request":
            print(f"R12: event {event} has no PR body; the 401-430 test allowance was enforced "
                  "at pull_request time, so only production > 400 and tests > 430 are checked here.")
            body = None
        else:
            body = pr_body(args.pr_body, parser)
        os.chdir(os.fsdecode(git("rev-parse", "--show-toplevel").rstrip(b"\n")))
        sys.exit(report(args.ref, body))
