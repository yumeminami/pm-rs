import re
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
BOUNDARY = re.compile(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])")
NAMES = {"polymarket", "pusd", "clob"}
STATES = {"MATCHED", "MINED", "RETRYING", "CONFIRMED", "FAILED"}


def words(line):
    for identifier in re.findall(r"[^\W_]+", line):
        pieces = BOUNDARY.split(identifier)
        i = 0
        while i < len(pieces):
            # Preserve mixed-case venue names across internal camel boundaries.
            end = i + 1
            name = pieces[i]
            while name.lower() not in NAMES and end < len(pieces):
                name += pieces[end]
                if not any(n.startswith(name.lower()) for n in NAMES):
                    break
                end += 1
            if name.lower() in NAMES:
                yield name
                i = end
            else:
                yield pieces[i]
                i += 1


def hits(line):
    for ident in re.findall(r"\w+", line):
        yield from hits_in(ident)


def hits_in(ident):
    tokens = list(words(ident))
    for i, word in enumerate(tokens):
        first = word.lower()
        second = tokens[i + 1].lower() if i + 1 < len(tokens) else ""
        if first in NAMES or word in STATES:
            yield word
        elif first in {"condition", "asset", "token"} and second == "id":
            yield first + "_id"
        elif first == "gamma" and second in {"api", "market", "client", "response"}:
            yield first + "_" + second


def scan(root, trees, allow):
    exceptions = set()
    for entry in allow.read_text().splitlines():
        if entry.strip() and not entry.lstrip().startswith("#"):
            fields = entry.split(":")
            if len(fields) != 5 or not all(field.strip() for field in fields):
                raise ValueError(f"invalid allow entry: {entry}")
            exceptions.add(tuple(fields[:3]))
    for tree in trees:
        if not (root / tree).is_dir():
            raise ValueError(f"missing core source tree {tree}")
        for path in sorted((root / tree).rglob("*")):
            rel = path.relative_to(root)
            if not path.is_file() or {"fixtures", "tests"} & set(path.relative_to(root / tree).parts[:-1]):
                continue
            for number, line in enumerate(path.read_text(errors="replace").splitlines(), 1):
                for word in hits(line):
                    if (str(rel), str(number), word) not in exceptions:
                        yield f"error: {rel}:{number}: {word}"


def check(root, trees, allow, emit=print):
    errors = list(scan(root, trees, allow))
    for error in errors:
        emit(error)
    return int(bool(errors))


def self_test():
    fixtures = SCRIPTS / "fixtures"
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        allow = root / "allow"
        allow.touch()
        output = []
        assert check(fixtures, ["venue_words_good"], allow, output.append) == 0
        assert check(fixtures, ["venue_words_bad"], allow, output.append) == 1
        expected = ["PolyMarket", "CLOB", "pUSD", "condition_id", "token_id",
                    "asset_id gamma_api", "MATCHED MINED RETRYING CONFIRMED FAILED"]
        assert output == [f"error: venue_words_bad/sample.rs:{i}: {word}"
                          for i, row in enumerate(expected, 1) for word in row.split()]
        rejected = len(output)
        controls = len((fixtures / "venue_words_good/sample.rs").read_text().splitlines())
        assert rejected == 12 and controls == 10
        (root / "src").mkdir()
        (root / "src/copy").write_text("// token_id\n")
        for entry, status in [("src/copy:1:token_id:test:R1", 0),
                              ("src/copy:2:token_id:test:R1", 1), ("", 1)]:
            allow.write_text(entry)
            output.clear()
            assert check(root, ["src"], allow, output.append) == status
            assert output == (["error: src/copy:1: token_id"] if status else [])
    print("venue words self-test passed")


if sys.argv[1:] == ["--self-test"]:
    self_test()
else:
    CORE = subprocess.run([str(SCRIPTS / "check_layers.sh"), "--print-core"], check=True,
                          capture_output=True, text=True, cwd=ROOT).stdout.split()
    assert CORE
    sys.exit(check(ROOT, CORE, SCRIPTS / "venue_words_allow.txt"))
