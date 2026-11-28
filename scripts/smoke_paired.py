#!/usr/bin/env python3
"""Independent real-process paired strategy scenarios; no network or credentials.

Checks known decimal balances, recorded-decision recovery, policy resimulation,
idempotent file retry, malformed inputs, persistent STOP and commit-before-crash.
"""
import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import queue
import signal
import subprocess
import tempfile
import threading

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/release/pm-engine"))
parser.add_argument("--legacy-binary", type=Path, help="Write each case prefix with this retained binary and verify continuation with both readers")
parser.add_argument("--crash", action="store_true")
parser.add_argument("--output", type=Path)
args = parser.parse_args()
engine = args.binary.resolve()
legacy = args.legacy_binary.resolve() if args.legacy_binary else None
results = []
reader_checks = []


def invoke(*words, ok=True, binary=None):
    p = subprocess.run([str(binary or engine), *map(str, words)], capture_output=True, text=True, timeout=20)
    assert (p.returncode == 0) == ok, (words, p.returncode, p.stdout, p.stderr)
    return json.loads(p.stdout) if ok else p


def write(path, data):
    path.write_text(json.dumps(data, sort_keys=True))
    return path


def config(taker=False, optimistic=True, cash=10_000_000):
    return dict(paired_version=1, policy="r4-local-fixed-v1", parameter_ref="synthetic-paired-v1",
                cash_micros=cash, optimistic=optimistic,
                markets=[dict(id=1, symbol="btc", start_s=1000, quote_start_s=1000, quote_end_s=1300,
                              up="1", down="2", tick_pips=100, min_qty_micros=1_000_000)],
                params=dict(shrink_ppt=0 if taker else 10**12, delta_ppt=20_000_000_000,
                            maker_edge_ppt=50_000_000_000, taker_edge_ppt=50_000_000_000,
                            fee_rate_ppt=64_000_000_000, base_qty_micros=10_000_000,
                            market_net_micros=100_000_000, market_cost_micros=100_000_000,
                            total_net_micros=200_000_000, total_cost_micros=100_000_000))


def book(leg, at=1_000_000, bid=4000, ask=6000):
    return dict(kind="book", market=1, leg=leg, source_ms=at,
                bids=[[bid, 20_000_000]], asks=[[ask, 20_000_000]])


def events(taker=False):
    rows = []

    def add(at, kind=None, **fields):
        rows.append(dict(sequence=len(rows)+1, at_ms=at, input=dict(kind=kind, **fields)))

    add(1_000_000, "reference", symbol="btc", twap=False,
        points=[[t*1000, 100_000_000_000+(8_000_000 if t % 2 else 0)] for t in range(980, 1001)])
    add(1_000_000, "reference", symbol="btc", twap=True,
        points=[[1_000_000, 90_000_000_000 if taker else 100_000_000_000]])
    add(1_000_000, **book("up", ask=4500 if taker else 6000))
    add(1_000_000, **book("down"))
    add(1_000_000, "resume")
    return rows, add


def assert_cash(view, available, settled, exposure, fees=0):
    b = view["balances"]
    assert (b["available_cash"], b["settled_cash"], b["exposure_cash"], b["cash_fees"]) == (
        available, settled, exposure, fees), b


def run_case(root, name, cfg, rows, check):
    home = root/name
    home.mkdir(mode=0o700)
    journal = home/"journal"
    opening = invoke("paired-init", journal, write(home/"config.json", cfg), binary=legacy)
    assert opening["paused"] and not opening["live_authority"]
    if legacy:
        prefix = write(home/"prefix.json", dict(version=1, events=rows[:-1]))
        prior = invoke("paired-apply", journal, prefix, binary=legacy)
        assert invoke("paired-info", journal) == prior
        reader_checks.append(name + "_old_prefix")
    file = write(home/"events.json", dict(version=1, events=rows))
    view = invoke("paired-apply", journal, file)
    check(view)
    segment = journal/"seg-00000000000000000001.pmj"
    before = segment.read_bytes()
    assert invoke("paired-apply", journal, file) == view  # Full-file retry, no duplicate fill.
    assert segment.read_bytes() == before
    assert invoke("paired-info", journal) == view
    resim = invoke("paired-resim", journal)
    assert resim.pop("resimulation_verified")
    expected = dict(view)
    expected.pop("resimulation_verified")
    assert resim == expected
    if legacy:
        assert invoke("paired-info", journal, binary=legacy) == view
        old_resim = invoke("paired-resim", journal, binary=legacy)
        assert old_resim.pop("resimulation_verified")
        assert old_resim == expected
        assert segment.read_bytes() == before
        reader_checks.append(name + "_new_continuation")
    # A conflicting duplicate, event gap and invalid future input cannot mutate the account.
    wrong = copy.deepcopy(rows[-1])
    wrong["at_ms"] += 1
    bad_batches = [[wrong], [dict(sequence=len(rows)+2, at_ms=1_400_000, input=dict(kind="clock"))],
                   [dict(sequence=len(rows)+1, at_ms=1_400_000, input=book("up", 1_400_001))]]
    for bad in bad_batches:
        invoke("paired-apply", journal, write(home/"bad.json", dict(version=1, events=bad)), ok=False)
        assert segment.read_bytes() == before
    assert "foreign engine record" in invoke("info", journal, ok=False).stderr
    # Real STOP is checked before reading the nonexistent input file.
    (home/"STOP").write_text("stop=1\tpaired-smoke\t1000000\ttest")
    stopped = invoke("paired-apply", journal, home/"missing.json", ok=False)
    assert stopped.returncode == 78 and "Stop" in stopped.stderr
    (home/"STOP").unlink()
    results.append(dict(scenario=name, state_sha256=view["state_sha256"], events=len(rows),
                        executions=len(view["executions"]), retry_identical=True, resimulation_identical=True))
    return home


with tempfile.TemporaryDirectory(prefix="pm-paired-") as temporary:
    root = Path(temporary)
    for optimistic in (True, False):
        rows, add = events()
        add(1_000_250, "clock")
        # This source print predates arrival and cannot fill either model.
        add(1_000_251, "trade", market=1, leg="up", source_ms=1_000_249,
            sell_aggressor=True, price_pips=4000, qty_micros=5_000_000)
        add(1_000_252, "trade", market=1, leg="up", source_ms=1_000_252,
            sell_aggressor=True, price_pips=4000, qty_micros=25_000_000)
        add(1_000_253, "pause")
        add(1_000_254, "finality", execution=1, reversed=False)
        # The earlier print may consume external queue but never an order that
        # did not yet exist. Both then fill 10 shares in this 25-share print.
        def check_maker(v):
            assert len(v["executions"]) == 1
            assert v["executions"][0]["shares"] == 10_000_000
            assert_cash(v, 6_000_000, 6_000_000, 6_000_000)
        run_case(root, "maker-optimistic" if optimistic else "maker-conservative",
                 config(optimistic=optimistic), rows, check_maker)

    for reversed in (False, True):
        rows, add = events(taker=True)
        add(1_000_249, "clock")
        add(1_000_250, **book("up", 1_000_250, ask=4500))
        add(1_000_251, "pause")
        add(1_000_252, "finality", execution=1, reversed=reversed)
        add(1_000_253, "finality", execution=1, reversed=reversed)
        def check_taker(v):
            assert len(v["executions"]) == 1
            fill = v["executions"][0]
            assert (fill["shares"], fill["cash"], fill["fee"], fill["at_ms"]) == (10_000_000, 4_500_000, 158_400, 1_000_250)
            assert not fill["maker"]
            cash = 10_000_000 if reversed else 5_341_600
            assert_cash(v, cash, cash, cash, 0 if reversed else 158_400)
        run_case(root, "taker-reversed" if reversed else "taker-final", config(taker=True), rows, check_taker)

    rows, add = events()
    add(1_000_250, "book_gap", market=1)
    add(1_000_251, "restart")
    add(1_000_252, "resume")
    def check_gap(v):
        assert not v["executions"] and len(v["orders"]) == 2
        assert v["balances"]["reserved_cash"] == 0
        assert_cash(v, 10_000_000, 10_000_000, 10_000_000)
    run_case(root, "gap-restart", config(), rows, check_gap)

    rows, add = events()
    def check_funding(v):
        assert len(v["orders"]) == 1 and v["orders"]["1"]["spec"]["leg"] == "up"
        assert v["balances"]["available_cash"] == 1808
    run_case(root, "one-cash-owner", config(cash=4_010_000), rows, check_funding)

    cfg = config()
    cfg["credentials"] = {"secret": "synthetic-invalid-field"}
    bad_home = root/"bad-opening"
    invoke("paired-init", bad_home, write(root/"bad-config.json", cfg), ok=False)
    assert not bad_home.exists()
    foreign = root/"legacy"
    invoke("init", foreign, 10_000_000, "123")
    assert "foreign paired record" in invoke("paired-info", foreign, ok=False).stderr

    if args.crash:
        for point in ("after-paired-commit", "after-paired-fill-commit"):
            home = root/point
            home.mkdir(mode=0o700)
            journal = home/"journal"
            invoke("paired-init", journal, write(home/"config.json", config(taker=True)))
            rows, add = events(taker=True)
            invoke("paired-apply", journal, write(home/"setup.json", dict(version=1, events=rows)))
            add(1_000_250, **book("up", 1_000_250, ask=4500))
            file = write(home/"fill.json", dict(version=1, events=[rows[-1]]))
            env = dict(os.environ, PM_ENGINE_PAUSE_AT=point)
            p = subprocess.Popen([str(engine), "paired-apply", str(journal), str(file)],
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
            lines = queue.Queue()
            threading.Thread(target=lambda: lines.put(p.stdout.readline()), daemon=True).start()
            try:
                assert lines.get(timeout=15).strip() == "CHECKPOINT " + point
                p.kill()
                p.communicate(timeout=5)
                assert p.returncode == -signal.SIGKILL
            finally:
                if p.poll() is None:
                    p.kill()
                    p.communicate(timeout=5)
            recovered = invoke("paired-info", journal)
            assert recovered["sequence"] == 6 and len(recovered["executions"]) == 1
            assert invoke("paired-apply", journal, file) == recovered
            assert invoke("paired-resim", journal)["state_sha256"] == recovered["state_sha256"]
            results.append(dict(scenario=point, signal="SIGKILL", executions=1,
                                state_sha256=recovered["state_sha256"], retry_identical=True))

report = dict(scope="recorded-input-paired-paper", network=False, calibration="uncalibrated",
              engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(), results=results,
              legacy_binary_sha256=hashlib.sha256(legacy.read_bytes()).hexdigest() if legacy else None,
              cross_version_reader_checks=reader_checks)
if args.output:
    args.output.write_text(json.dumps(report, sort_keys=True, indent=2)+"\n")
print(json.dumps(report, sort_keys=True))
