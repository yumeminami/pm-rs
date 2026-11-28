#!/usr/bin/env python3
"""Effective parameters through real offline owners, with independent cash amounts.

All prices, rates and fills are synthetic. An optional immutable old executable
creates/verifies the unchanged prefix and must refuse the first new parameter event.
"""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("--binary", type=Path, default=Path("target/debug/pm-engine"))
p.add_argument("--legacy-binary", type=Path)
p.add_argument("--output", type=Path)
args = p.parse_args()
engine = args.binary.resolve()
legacy = args.legacy_binary.resolve() if args.legacy_binary else None
repo = Path(__file__).resolve().parents[1]


def invoke(binary, *words, ok=True):
    result = subprocess.run([str(binary), *map(str, words)], capture_output=True, text=True, timeout=25)
    assert (result.returncode == 0) == ok, (words, result.returncode, result.stdout, result.stderr)
    return json.loads(result.stdout) if ok else result.stderr


def write(file, value):
    file.write_text(json.dumps(value))
    return file


with tempfile.TemporaryDirectory(prefix="pm-effective-parameters-") as temporary:
    root = Path(temporary)
    journal, parameter_file = root / "journal", root / "parameters.json"
    config = json.loads((repo / "fixtures/paired/config.json").read_text())
    config["cash_micros"] = 20_000_000
    config["params"]["shrink_ppt"] = 0
    eth = dict(config["markets"][0], id=2, symbol="eth", up="3", down="4")
    config["markets"].append(eth)
    invoke(legacy or engine, "paired-init", journal, write(root / "opening.json", config))
    rows = []

    def event(at, kind, **fields):
        rows.append(dict(sequence=len(rows) + 1, at_ms=at, input=dict(kind=kind, **fields)))

    for symbol, market in [("btc", 1), ("eth", 2)]:
        event(1_000_000, "reference", symbol=symbol, twap=False,
              points=[[t * 1000, 100_000_000_000 + (8_000_000 if t % 2 else 0)] for t in range(980, 1001)])
        event(1_000_000, "reference", symbol=symbol, twap=True, points=[[1_000_000, 90_000_000_000]])
        for leg, ask in [("up", 4500), ("down", 6000)]:
            event(1_000_000, "book", market=market, leg=leg, source_ms=1_000_000,
                  bids=[[4000, 20_000_000]], asks=[[ask, 20_000_000]])
    prefix = invoke(legacy or engine, "paired-apply", journal, write(root / "seed.json", dict(version=1, events=rows)))
    assert invoke(engine, "paired-info", journal) == prefix
    resim = invoke(engine, "paired-resim", journal)
    assert resim == dict(prefix, resimulation_verified=True)
    opening = invoke(engine, "paired-parameters", journal)
    assert opening["revision"] == opening["sequence"] == opening["at_ms"] == 0
    assert opening["previous"] is None and "effective_parameters" not in prefix
    segment = journal / "seg-00000000000000000001.pmj"
    before = segment.read_bytes()
    # No external parser may coalesce a duplicate key or normalize floats for us.
    valid = copy.deepcopy(opening["document"])
    valid["reference"] = "synthetic-effective-two-assets"
    valid["profiles"][0]["fee_rate_ppt"] = 50_000_000_000
    valid["profiles"][1]["fee_rate_ppt"] = 10_000_000_000
    valid["profiles"][1]["base_qty_micros"] = 5_000_000
    raw = json.dumps(valid)
    malformed = ["{", '{"version":1,' + raw[1:],
                 raw.replace('"symbol": "btc"', '"symbol":"btc","symbol":"btc"'),
                 raw[:-1] + ',"secret":"parameter-secret-canary"}', raw + " " * 8192]
    for document in malformed:
        parameter_file.write_text(document)
        invoke(engine, "paired-configure", journal, 1_000_000, opening["sha256"], parameter_file, ok=False)
        assert segment.read_bytes() == before
    parameter_file.write_text(raw)
    invoke(engine, "paired-configure", journal, 1_000_000, "00" * 32, parameter_file, ok=False)
    assert segment.read_bytes() == before
    first = invoke(engine, "paired-configure", journal, 1_000_000, opening["sha256"], parameter_file)
    assert first["revision"] == 1 and first["document"] == valid and first["sequence"] == 9
    assert first["previous"] == list(bytes.fromhex(opening["sha256"]))
    if legacy:
        assert "parameters" in invoke(legacy, "paired-info", journal, ok=False)
    after_update = segment.read_bytes()
    # A byte-identical recorded-event retry is idempotent. A stale new CLI update is refused.
    retry = dict(sequence=first["sequence"], at_ms=first["at_ms"],
                 input=dict(kind="parameters", expected=list(bytes.fromhex(opening["sha256"])), document=valid))
    invoke(engine, "paired-apply", journal, write(root / "retry.json", dict(version=1, events=[retry])))
    invoke(engine, "paired-configure", journal, 1_000_000, opening["sha256"], parameter_file, ok=False)
    assert segment.read_bytes() == after_update

    def apply(inputs):
        previous = invoke(engine, "paired-info", journal)
        batch = [dict(sequence=previous["sequence"] + index + 1, at_ms=at, input=value)
                 for index, (at, value) in enumerate(inputs)]
        return invoke(engine, "paired-apply", journal, write(root / "events.json", dict(version=1, events=batch)))

    def book(market, at):
        return at, dict(kind="book", market=market, leg="up", source_ms=at,
                        bids=[[4000, 20_000_000]], asks=[[4500, 20_000_000]])

    apply([(1_000_000, dict(kind="resume"))])
    before = segment.read_bytes()
    invoke(engine, "paired-configure", journal, 1_000_000, first["sha256"], parameter_file, ok=False)
    assert segment.read_bytes() == before
    filled = apply([book(1, 1_000_250), book(2, 1_000_251), book(2, 1_000_501),
                    (1_000_502, dict(kind="pause"))])
    amounts = [(r["market"], r["shares"], r["cash"], r["fee"]) for r in filled["executions"]]
    assert amounts == [(1, 10_000_000, 4_500_000, 123_750), (2, 5_000_000, 2_250_000, 12_375)], amounts
    assert filled["balances"]["exposure_cash"] == filled["balances"]["available_cash"] == 13_113_875
    assert filled["balances"]["settled_cash"] == 20_000_000
    second_doc = copy.deepcopy(valid)
    second_doc["total_cost_micros"] = 1_000_000
    for profile in second_doc["profiles"]:
        profile["fee_rate_ppt"] = 0
    second = invoke(engine, "paired-configure", journal, 1_000_503, first["sha256"], write(parameter_file, second_doc))
    settled = apply([(1_000_504, dict(kind="finality", execution=n, reversed=False)) for n in [1, 2]] +
                    [(1_000_505, dict(kind="resume")), (1_000_506, dict(kind="pause"))])
    assert settled["balances"]["settled_cash"] == settled["balances"]["available_cash"] == 13_113_875
    assert settled["balances"]["cash_fees"] == 136_125
    assert not any(o["phase"] in ("waiting", "live") for o in settled["orders"].values())
    assert [r["shares"] for r in settled["executions"]] == [10_000_000, 5_000_000]
    assert [r["fee"] for r in settled["executions"]] == [123_750, 12_375]
    third = invoke(engine, "paired-configure", journal, 1_000_507, second["sha256"], write(parameter_file, opening["document"]))
    assert third["revision"] == 3 and third["sha256"] != opening["sha256"]
    before = segment.read_bytes()
    invoke(engine, "paired-configure", journal, 1_000_507, opening["sha256"], write(parameter_file, valid), ok=False)
    invoke(engine, "paired-configure", journal, 1_000_507, third["sha256"], write(parameter_file, opening["document"]), ok=False)
    assert segment.read_bytes() == before and b"parameter-secret-canary" not in before
    recovered = invoke(engine, "paired-info", journal)
    assert recovered["effective_parameters"] == third
    assert recovered["parameter_ref"] == opening["document"]["reference"]
    assert invoke(engine, "paired-resim", journal) == dict(recovered, resimulation_verified=True)
    report = dict(schema="effective-parameters-evidence-1", synthetic=True,
                  engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
                  legacy_sha256=hashlib.sha256(legacy.read_bytes()).hexdigest() if legacy else None,
                  legacy_prefix_identical=legacy is not None, old_reader_refused=legacy is not None,
                  prefix_state_sha256=prefix["state_sha256"], final_state_sha256=recovered["state_sha256"],
                  effective_sha256=third["sha256"], revision=third["revision"],
                  execution_amounts=amounts, settled_cash_micros=13_113_875, original_fees_micros=136_125,
                  pause_required=True, malformed_updates_atomic=True, exact_event_retry_idempotent=True,
                  lower_limit_preserved_positions=True, fee_update_preserved_old_finality=True,
                  stale_and_aba_rejected=True, resimulation_identical=True,
                  real_credentials_used=False, live_orders_sent=False)
    print(json.dumps(report, sort_keys=True))
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")
