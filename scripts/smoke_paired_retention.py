#!/usr/bin/env python3
"""Active quote churn, archived fill finality and durable order retention.

Synthetic normalized input; actual engine processes and journal. No network/keys.
The fixture retains three fills: two pending and one final before compaction.
Late finality finalizes the first and reverses the second: 20 shares cost $8.
"""
import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import queue
import shutil
import signal
import subprocess
import sys
import tempfile
import threading


def write(file, value):
    file.write_text(json.dumps(value, sort_keys=True))
    return file


def invoke(engine, *words, ok=True):
    p = subprocess.run([str(engine), *map(str, words)], capture_output=True,
                       text=True, timeout=240)
    assert (p.returncode == 0) == ok, (words, p.returncode, p.stdout, p.stderr)
    return json.loads(p.stdout) if ok else p


def fixture():
    cfg = dict(paired_version=1, policy="r4-local-fixed-v1", parameter_ref="retention-churn-v1",
               cash_micros=100_000_000, optimistic=True,
               markets=[dict(id=1, symbol="btc", start_s=1000, quote_start_s=1000,
                             quote_end_s=1300, up="1", down="2", tick_pips=100,
                             min_qty_micros=1_000_000)],
               params=dict(shrink_ppt=10**12, delta_ppt=20_000_000_000,
                           maker_edge_ppt=50_000_000_000, taker_edge_ppt=50_000_000_000,
                           fee_rate_ppt=64_000_000_000, base_qty_micros=10_000_000,
                           market_net_micros=100_000_000, market_cost_micros=100_000_000,
                           total_net_micros=200_000_000, total_cost_micros=100_000_000))
    rows = []

    def add(at, kind, **fields):
        rows.append(dict(sequence=len(rows)+1, at_ms=at, input=dict(kind=kind, **fields)))

    add(1_000_000, "reference", symbol="btc", twap=False,
        points=[[t*1000, 100_000_000_000 + (8_000_000 if t % 2 else 0)]
                for t in range(980, 1001)])
    add(1_000_000, "reference", symbol="btc", twap=True,
        points=[[1_000_000, 100_000_000_000]])
    for i in range(550):
        at = 1_000_000 + i*250
        if i:
            add(at, "reference", symbol="btc", twap=False,
                points=[[at, 100_000_000_000 + (8_000_000 if i % 2 else 0)]])
        for leg in ("up", "down"):
            add(at, "book", market=1, leg=leg, source_ms=at,
                bids=[[4000, 20_000_000]], asks=[[6000, 20_000_000]])
        add(at, "resume")
        add(at+250, "clock")
        if i == 127:
            retirement_index = len(rows)-1
        if i in (0, 150, 300):
            add(at+250, "trade", market=1, leg="up", source_ms=at+250,
                sell_aggressor=True, price_pips=4000, qty_micros=10_000_000)
            if i == 300:
                add(at+250, "finality", execution=3, reversed=False)
        add(at+250, "pause")
        if i == 269:
            legacy_capacity_end = len(rows)
    before_finality = len(rows)
    at = rows[-1]["at_ms"]
    add(at, "finality", execution=1, reversed=False)
    add(at, "finality", execution=2, reversed=True)
    add(at, "finality", execution=1, reversed=False)
    add(at, "finality", execution=2, reversed=True)
    return cfg, rows, retirement_index, legacy_capacity_end, before_finality


def log_hash(journal):
    return {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(journal.glob("*.pmj"))}


def summary(view):
    return dict(state_sha256=view["state_sha256"], sequence=view["sequence"],
                resident_orders=len(view["orders"]), retention=view["order_retention"],
                executions=view["executions"], balances=view["balances"])


def check_final(view):
    r = view["order_retention"]
    assert r["allocated_orders"] == 1103, r
    assert r["allocated_orders"] == r["archived_orders"] + len(view["orders"])
    assert r["archived_orders"] > 900 and len(view["orders"]) < 256
    assert len(view["executions"]) == 3
    assert [f["status"] for f in view["executions"]] == ["final", "reversed", "final"]
    assert all(str(f["order"]) not in view["orders"] for f in view["executions"])
    b = view["balances"]
    assert (b["exposure_cash"], b["settled_cash"], b["available_cash"]) == (92_000_000,)*3, b
    assert b["reserved_cash"] == b["cash_fees"] == 0
    assert b["inventories"][0] == dict(market=1, leg="up", exposure=20_000_000,
                                         available=20_000_000, settled=20_000_000)
    assert b["inventories"][1] == dict(market=1, leg="down", exposure=0, available=0, settled=0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/pm-engine"))
    parser.add_argument("--legacy-binary", type=Path)
    parser.add_argument("--crash", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    engine = args.binary.resolve()
    cfg, rows, crash_index, capacity_end, late = fixture()
    assert len(rows) <= 4096
    root = Path(tempfile.mkdtemp(prefix="pm-paired-retention-"))
    try:
        config = write(root/"config.json", cfg)
        journal = root/"journal"
        batch = write(root/"events.json", dict(version=1, events=rows))
        invoke(engine, "paired-init", journal, config)
        pending = invoke(engine, "paired-apply", journal,
                         write(root/"pending.json", dict(version=1, events=rows[:late])))
        assert [f["status"] for f in pending["executions"]] == ["provisional", "provisional", "final"]
        assert all(str(f["order"]) not in pending["orders"] for f in pending["executions"])
        assert pending["balances"]["exposure_cash"] == 88_000_000
        assert pending["balances"]["settled_cash"] == 96_000_000
        view = invoke(engine, "paired-apply", journal, batch)
        check_final(view)
        hashed = log_hash(journal)
        assert invoke(engine, "paired-apply", journal, batch) == view
        assert invoke(engine, "paired-info", journal) == view
        assert invoke(engine, "paired-resim", journal)["state_sha256"] == view["state_sha256"]
        bad = copy.deepcopy(rows[0])
        bad["at_ms"] += 1
        invoke(engine, "paired-apply", journal,
               write(root/"bad.json", dict(version=1, events=[bad])), ok=False)
        assert log_hash(journal) == hashed
        report = dict(scope="paired-terminal-order-retention", network=False,
                      engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
                      fixture_sha256=hashlib.sha256(batch.read_bytes()).hexdigest(),
                      pending=summary(pending), final=summary(view), retry_identical=True,
                      recorded_replay=True, policy_resimulation=True)
        if args.legacy_binary:
            old = args.legacy_binary.resolve()
            home = root/"legacy"
            invoke(old, "paired-init", home, config)
            bound = invoke(old, "paired-apply", home, write(root/"capacity.json",
                           dict(version=1, events=rows[:capacity_end])))
            assert len(bound["orders"]) == max(map(int, bound["orders"])) == 512
            assert invoke(engine, "paired-resim", home)["state_sha256"] == bound["state_sha256"]
            continued = invoke(engine, "paired-apply", home, batch)
            # The exhausted old owner missed quotes. It must still keep the same
            # account, resume with IDs above 512, and settle all three actual fills.
            assert continued["order_retention"]["allocated_orders"] > 1024
            assert continued["balances"] == view["balances"]
            assert invoke(engine, "paired-resim", home)["state_sha256"] == continued["state_sha256"]
            assert invoke(old, "paired-info", home, ok=False).returncode != 0
            report["migration"] = dict(legacy_engine_sha256=hashlib.sha256(old.read_bytes()).hexdigest(),
                                       legacy_orders=512, legacy_state_sha256=bound["state_sha256"],
                                       continued=summary(continued), old_reader_refused=True)
        if args.crash:
            home = root/"crash"
            invoke(engine, "paired-init", home, config)
            invoke(engine, "paired-apply", home, write(root/"prefix.json",
                   dict(version=1, events=rows[:crash_index])))
            rest = write(root/"rest.json", dict(version=1, events=rows[crash_index:]))
            point = "after-paired-retirement-commit"
            p = subprocess.Popen([str(engine), "paired-apply", str(home), str(rest)],
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                 env=dict(os.environ, PM_ENGINE_PAUSE_AT=point))
            lines = queue.Queue()
            threading.Thread(target=lambda: lines.put(p.stdout.readline()), daemon=True).start()
            try:
                assert lines.get(timeout=60).strip() == "CHECKPOINT " + point
                p.kill()
                p.communicate(timeout=5)
                assert p.returncode == -signal.SIGKILL
            finally:
                if p.poll() is None:
                    p.kill()
                    p.communicate(timeout=5)
            recovered = invoke(engine, "paired-info", home)
            assert recovered["sequence"] == rows[crash_index]["sequence"]
            assert recovered["order_retention"]["archived_orders"] > 0
            assert recovered["executions"][0]["status"] == "provisional"
            assert "1" not in recovered["orders"]
            finished = invoke(engine, "paired-apply", home, batch)
            assert finished == view
            assert log_hash(home) == hashed
            assert invoke(engine, "paired-resim", home)["state_sha256"] == view["state_sha256"]
            report["crash"] = dict(point=point, signal="SIGKILL", recovered=summary(recovered),
                                   continuation_identical=True, journal_identical=True)
        if args.output:
            write(args.output, report)
        print(json.dumps(report, sort_keys=True))
    except BaseException:
        print(f"Retention failure evidence retained at {root}", file=sys.stderr)
        raise
    else:
        shutil.rmtree(root)


if __name__ == "__main__":
    main()
