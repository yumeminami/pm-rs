#!/usr/bin/env python3
"""Synthetic cash-budget paired execution, old-reader boundary and real SIGKILLs.

Checks independent decimal amounts through actual CLI owners and immutable logs.
No credentials, network, venue authority or profitability/calibration assertion.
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
import tempfile
import threading


def write(path, value):
    path.write_text(json.dumps(value, sort_keys=True))
    return path


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def journal_bytes(path):
    return b"".join(p.read_bytes() for p in sorted(path.glob("seg-*.pmj")))


def book(at, size=20_000_000, ask=1000):
    return dict(kind="book", market=1, leg="up", source_ms=at,
                bids=[[500, 20_000_000]], asks=[[ask, size]])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/pm-engine"))
    parser.add_argument("--legacy-binary", type=Path)
    parser.add_argument("--crash", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    engine = args.binary.resolve()
    legacy = args.legacy_binary.resolve() if args.legacy_binary else None
    repo = Path(__file__).resolve().parents[1]
    env = dict(os.environ)
    for key in ("CREDENTIALS_DIRECTORY", "PM_ENGINE_PAUSE_AT"):
        env.pop(key, None)

    def invoke(*words, binary=engine, ok=True):
        result = subprocess.run([str(binary), *map(str, words)], capture_output=True,
                                text=True, timeout=25, env=env)
        assert (result.returncode == 0) == ok, (words, result.returncode, result.stdout, result.stderr)
        return json.loads(result.stdout) if ok else result.stderr

    def apply(journal, inputs, name="events.json", binary=engine):
        previous = invoke("paired-info", journal, binary=binary)
        rows = [dict(sequence=previous["sequence"] + n + 1, at_ms=at, input=value)
                for n, (at, value) in enumerate(inputs)]
        file = write(journal.parent / name, dict(version=1, events=rows))
        view = invoke("paired-apply", journal, file, binary=binary)
        return view, file

    def replay(journal, view):
        before = journal_bytes(journal)
        assert invoke("paired-info", journal) == view
        assert invoke("paired-resim", journal) == dict(view, resimulation_verified=True)
        assert journal_bytes(journal) == before

    def setup(root, name, optimistic=True):
        home = root / name
        home.mkdir(mode=0o700)
        journal = home / "journal"
        cfg = json.loads((repo / "fixtures/paired/config.json").read_text())
        cfg["cash_micros"] = 10_000_000
        cfg["optimistic"] = optimistic
        cfg["params"].update(shrink_ppt=0, maker_edge_ppt=10**12,
                             base_qty_micros=2_000_000, fee_rate_ppt=100_000_000_000)
        writer = legacy or engine
        invoke("paired-init", journal, write(home / "config.json", cfg), binary=writer)
        inputs = [
            (1_000_000, dict(kind="reference", symbol="btc", twap=False,
                            points=[[t * 1000, 100_000_000_000 + (8_000_000 if t % 2 else 0)]
                                    for t in range(980, 1001)])),
            (1_000_000, dict(kind="reference", symbol="btc", twap=True,
                            points=[[1_000_000, 90_000_000_000]])),
            (1_000_000, book(1_000_000, ask=2000)),
            (1_000_000, dict(book(1_000_000, ask=6000), leg="down")),
        ]
        apply(journal, inputs, binary=writer)
        opening = invoke("paired-parameters", journal, binary=writer)
        plain = dict(opening["document"], reference="synthetic-budget-legacy-prefix")
        invoke("paired-configure", journal, 1_000_000, opening["sha256"],
               write(home / "plain.json", plain), binary=writer)
        prefix = invoke("paired-info", journal, binary=writer)
        replay(journal, prefix)
        if legacy:
            assert invoke("paired-resim", journal, binary=legacy) == dict(prefix, resimulation_verified=True)
        return journal, prefix

    def budget_update(journal):
        current = invoke("paired-parameters", journal)
        document = dict(current["document"], reference="synthetic-paired-budget",
                        v3_budget_taker=dict(version=1, share_limits="nominal_targets",
                                             btc_cash_cap_micros=400_000, eth_cash_cap_micros=0,
                                             fee_rate_bound_ppt=100_000_000_000))
        return current, document

    def configure(journal):
        current, document = budget_update(journal)
        updated = invoke("paired-configure", journal, 1_000_000, current["sha256"],
                         write(journal.parent / "budget.json", document))
        if legacy:
            before = journal_bytes(journal)
            for command in ("paired-info", "paired-resim"):
                error = invoke(command, journal, binary=legacy, ok=False)
                assert "budget profile requires authenticated V3 owner" in error, error
            assert journal_bytes(journal) == before
        retry = dict(sequence=updated["sequence"], at_ms=updated["at_ms"],
                     input=dict(kind="parameters", expected=list(bytes.fromhex(current["sha256"])),
                                document=document))
        before = journal_bytes(journal)
        invoke("paired-apply", journal, write(journal.parent / "parameter-retry.json",
                                              dict(version=1, events=[retry])))
        invoke("paired-configure", journal, 1_000_000, current["sha256"],
               journal.parent / "budget.json", ok=False)
        assert journal_bytes(journal) == before
        return updated

    def filled(view):
        assert len(view["executions"]) == 1, view
        row = view["executions"][0]
        assert (row["shares"], row["cash"], row["fee"]) == (4_000_000, 400_000, 36_000), row
        order = view["orders"][str(row["order"])]
        assert order["spec"]["qty_micros"] == 2_000_000
        assert order["cash_cap"] == 448_192 and order["spent"] == 436_000
        assert order["budget"] == dict(cash_micros=400_000, minimum_shares_micros=2_000_000,
                                       tick_pips=100, actual_shares_micros=4_000_000,
                                       gross_spent_micros=400_000, cash_fees_micros=36_000)
        assert view["balances"]["available_cash"] == 9_564_000
        assert view["balances"]["reserved_cash"] == 0
        return order

    cases, crashes = [], []
    with tempfile.TemporaryDirectory(prefix="pm-paired-budget-") as temporary:
        root = Path(temporary).resolve()
        for optimistic in (True, False):
            for reversed_fill in (False, True):
                name = f"{'optimistic' if optimistic else 'conservative'}-{'reversed' if reversed_fill else 'final'}"
                journal, prefix = setup(root, name, optimistic)
                current, document = budget_update(journal)
                before = journal_bytes(journal)
                for key, value in (("btc_cash_cap_micros", 405_000), ("btc_cash_cap_micros", 0),
                                   ("fee_rate_bound_ppt", 99_000_000_000), ("share_limits", "hard_maximum")):
                    bad = copy.deepcopy(document)
                    bad["v3_budget_taker"][key] = value
                    invoke("paired-configure", journal, 1_000_000, current["sha256"],
                           write(journal.parent / "bad.json", bad), ok=False)
                    assert journal_bytes(journal) == before
                updated = configure(journal)
                waiting, _ = apply(journal, [(1_000_000, dict(kind="resume"))])
                assert waiting["orders"]["1"]["spec"]["kind"] == "waiting_take"
                assert waiting["orders"]["1"]["remaining"] == 2_000_000
                assert waiting["balances"]["reserved_cash"] == 448_192
                before = journal_bytes(journal)
                invoke("paired-configure", journal, 1_000_000, updated["sha256"],
                       journal.parent / "budget.json", ok=False)
                assert journal_bytes(journal) == before
                for at in (1_000_249, 1_000_250, 1_000_499):
                    waiting, _ = apply(journal, [(at, dict(kind="clock"))])
                    assert not waiting["executions"]
                    assert waiting["balances"]["reserved_cash"] == 448_192
                view, file = apply(journal, [(1_000_500, book(1_000_500))], "fill.json")
                old = filled(view)
                before = journal_bytes(journal)
                assert invoke("paired-apply", journal, file) == view
                assert journal_bytes(journal) == before
                apply(journal, [(1_000_501, dict(kind="pause"))])
                # Remove the profile and fee assumption; old terms remain typed in the order.
                next_doc = copy.deepcopy(updated["document"])
                next_doc.pop("v3_budget_taker")
                for p in next_doc["profiles"]:
                    p["fee_rate_ppt"] = 0
                invoke("paired-configure", journal, 1_000_502, updated["sha256"],
                       write(journal.parent / "no-budget.json", next_doc))
                assert invoke("paired-info", journal)["orders"]["2"] == old
                finality = dict(kind="finality", execution=1, reversed=reversed_fill)
                view, file = apply(journal, [(1_000_503, finality), (1_000_504, finality),
                                              (1_000_505, dict(kind="resume")),
                                              (1_000_506, dict(kind="pause"))], "settled.json")
                cash = 10_000_000 if reversed_fill else 9_564_000
                fees = 0 if reversed_fill else 36_000
                b = view["balances"]
                assert (b["available_cash"], b["settled_cash"], b["exposure_cash"], b["cash_fees"]) == (cash, cash, cash, fees)
                assert len(view["executions"]) == 1
                assert all(o["phase"] == "finished" for o in view["orders"].values())
                before = journal_bytes(journal)
                assert invoke("paired-apply", journal, file) == view
                assert journal_bytes(journal) == before
                replay(journal, view)
                cases.append(dict(scenario=name, prefix_state_sha256=prefix["state_sha256"],
                                  final_state_sha256=view["state_sha256"], journal_sha256=hashlib.sha256(before).hexdigest(),
                                  shares_micros=4_000_000, gross_cash_micros=400_000,
                                  settled_cash_micros=cash, settled_fees_micros=fees))

        journal, _ = setup(root, "insufficient-cash-depth")
        configure(journal)
        apply(journal, [(1_000_000, dict(kind="resume"))])
        view, _ = apply(journal, [(1_000_250, book(1_000_250, size=3_000_000))])
        assert not view["executions"] and view["balances"]["available_cash"] == 10_000_000
        assert any(s["reason"].endswith(":budget_cash_depth") for s in view["latest_decisions"]["steps"])
        replay(journal, view)
        cases.append(dict(scenario="insufficient-cash-depth", final_state_sha256=view["state_sha256"],
                          executions=0, available_cash_micros=10_000_000))

        if args.crash:
            for kind, after in (("parameters", "after-paired-parameters-commit"), ("fill", "after-paired-fill-commit")):
                for hook in ("before-paired-commit", after):
                    journal, _ = setup(root, f"crash-{kind}-{hook}")
                    if kind == "parameters":
                        current, document = budget_update(journal)
                        at = 1_000_000
                        value = dict(kind="parameters", expected=list(bytes.fromhex(current["sha256"])), document=document)
                    else:
                        configure(journal)
                        apply(journal, [(1_000_000, dict(kind="resume"))])
                        at, value = 1_000_250, book(1_000_250)
                    previous = invoke("paired-info", journal)
                    file = write(journal.parent / "kill.json", dict(version=1, events=[
                        dict(sequence=previous["sequence"] + 1, at_ms=at, input=value)]))
                    control = journal.parent / "control"
                    shutil.copytree(journal, control)
                    expected = invoke("paired-apply", control, file)
                    if kind == "fill":
                        filled(expected)
                    before = journal_bytes(journal)
                    process = subprocess.Popen([str(engine), "paired-apply", str(journal), str(file)],
                                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                               env=dict(env, PM_ENGINE_PAUSE_AT=hook))
                    lines = queue.Queue()
                    threading.Thread(target=lambda: lines.put(process.stdout.readline()), daemon=True).start()
                    try:
                        assert lines.get(timeout=15).strip() == "CHECKPOINT " + hook
                        process.kill()
                        process.communicate(timeout=5)
                        assert process.returncode == -signal.SIGKILL
                    finally:
                        if process.poll() is None:
                            process.kill()
                            process.communicate(timeout=5)
                    recovered = invoke("paired-info", journal)
                    committed = hook != "before-paired-commit"
                    assert recovered == (expected if committed else previous)
                    assert journal_bytes(journal) == (journal_bytes(control) if committed else before)
                    assert invoke("paired-apply", journal, file) == expected
                    assert journal_bytes(journal) == journal_bytes(control)
                    replay(journal, expected)
                    crashes.append(dict(event=kind, hook=hook, signal="SIGKILL", committed=committed,
                                        recovered_state_sha256=recovered["state_sha256"],
                                        retried_state_sha256=expected["state_sha256"], exact_retry=True))

    report = dict(schema="paired-budget-evidence-1", synthetic=True, calibration="uncalibrated",
                  engine_sha256=sha(engine), legacy_sha256=sha(legacy) if legacy else None,
                  legacy_prefix_identical=legacy is not None, old_reader_refused=legacy is not None,
                  results=cases, crashes=crashes, real_credentials_used=False, live_orders_sent=False)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()
