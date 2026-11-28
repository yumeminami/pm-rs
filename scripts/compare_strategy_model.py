#!/usr/bin/env python3
"""Compare Rust fair-value component with AST-extracted, hash-pinned local r4 Python.

Does not import service modules, start feed threads, access DBs or send requests.
This is a decision-component comparison, not a strategy runtime or fill calibration.
"""
import argparse
import ast
import contextlib
import copy
import hashlib
import json
import math
import random
import subprocess
import tempfile
from decimal import Decimal, localcontext
from pathlib import Path
from types import SimpleNamespace

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/release/pm-engine"))
parser.add_argument("--output", type=Path)
args = parser.parse_args()
repo = Path(__file__).resolve().parents[1]
source = repo / "fixtures/strategy/r4-local"
manifest = json.loads((source / "provenance.json").read_text())
for row in manifest["files"]:
    assert hashlib.sha256((source / row["path"]).read_bytes()).hexdigest() == row["sha256"], row["path"]


def functions(file, names, owner=None):
    tree = ast.parse((source / file).read_text())
    body = tree.body if owner is None else next(n for n in tree.body if isinstance(n, ast.ClassDef) and n.name == owner).body
    selected = [n for n in body if isinstance(n, ast.FunctionDef) and n.name in names]
    assert {n.name for n in selected} == set(names)
    return compile(ast.Module(body=selected, type_ignores=[]), str(source / file), "exec")


clock = SimpleNamespace(now=0)
ns = dict(math=math, time=SimpleNamespace(time=lambda: clock.now / 1000), STALE_SECONDS=15,
          telemetry=SimpleNamespace(gauge=lambda *a, **kw: None))
exec(functions("paper_bot.py", ["cdf"]), ns)
ns["pb"] = SimpleNamespace(cdf=ns["cdf"])
exec(functions("chainlink_feed.py", ["spot", "reference_checked", "sigma_timed", "locked_integral"], "ChainlinkFeed"), ns)
exec(functions("dual_mm.py", ["cl_model"]), ns)


def reference(c):
    clock.now = c["now_ms"]
    points = [(t, p / 1_000_000) for t, p in c["spot"]]
    feed = SimpleNamespace(_lock=contextlib.nullcontext(), _spot={"btc/usd": points[-1]} if points else {},
        _spot_hist={"btc/usd": points}, _twap_hist={"btc/usd": [(t, p / 1_000_000) for t, p in c["twap"]]})
    for method in ("spot", "reference_checked", "sigma_timed", "locked_integral"):
        setattr(feed, method, lambda *a, name=method: ns[name](feed, *a))
    return ns["cl_model"](feed, "btc/usd", c["start_s"], c["duration_s"], c["now_ms"] // 1000)


rng = random.Random(71327)
cases = []
for index in range(900):
    remaining = ([0, 1, 29, 30, 59, 60, 61, 239, 240, 269, 270, 300][index % 12]
                 if index < 144 else rng.randrange(301))
    start = 1_800_000_000
    now = (start + 300 - remaining) * 1000
    base = [1_000_000, 2_000_000_000, 100_000_000_000, 9_000_000_000_000][index % 4]
    points = [[now - (60-i)*1000, base + rng.randrange(-1000, 1001)*base//1_000_000] for i in range(61)]
    c = dict(id=f"seed-{index}", start_s=start, duration_s=300, now_ms=now, spot=points,
             twap=[[start*1000-500, base]], shrink_ppt=[0, 750_000_000_000, 1_000_000_000_000][index % 3],
             bid_pips=4000, ask_pips=6000)
    m = reference(c)
    assert m is not None
    z = (-10 + index % 201 / 10) if index < 603 else rng.uniform(-9, 9)
    c["twap"][0][1] = max(1, round((m["expected"] - z*m["sd"])*1_000_000))
    cases.append(c)

base = next(copy.deepcopy(c) for c in cases if c["now_ms"] == (c["start_s"] + 60)*1000)


def variant(name, edit):
    c = copy.deepcopy(base)
    c["id"] = name
    edit(c)
    cases.append(c)


variant("reference-1000ms", lambda c: c["twap"][0].__setitem__(0, c["start_s"]*1000-1000))
variant("reference-1001ms", lambda c: c["twap"][0].__setitem__(0, c["start_s"]*1000-1001))
variant("reference-after-start", lambda c: c["twap"][0].__setitem__(0, c["start_s"]*1000+1))
variant("reference-equal-first-wins", lambda c: c["twap"].append([c["twap"][0][0], c["twap"][0][1]*2]))
variant("sigma-19-samples", lambda c: c.__setitem__("spot", c["spot"][-19:]))
variant("sigma-20-samples", lambda c: c.__setitem__("spot", c["spot"][-20:]))
variant("sigma-stale", lambda c: c.__setitem__("now_ms", c["now_ms"]+2501))
variant("sigma-age-bound", lambda c: c.__setitem__("now_ms", c["now_ms"]+2500))
variant("future-spot", lambda c: c["spot"][-1].__setitem__(0, c["now_ms"]+1))
variant("zero-volatility", lambda c: [p.__setitem__(1, 100_000_000_000) for p in c["spot"]])
variant("sigma-gap", lambda c: c.__setitem__("spot", c["spot"][:20]+c["spot"][24:]))
variant("duplicate-last-wins", lambda c: c["spot"].append([c["spot"][-1][0], c["spot"][-1][1]+100]))
variant("out-of-order-last-spot", lambda c: c["spot"].append(c["spot"][-2].copy()))
late = copy.deepcopy(cases[0])
late["id"] = "integral-uncovered"
late["spot"] = [[late["now_ms"]-(60-i)*500, p] for i, (_, p) in enumerate(late["spot"])]
cases.append(late)

# Independent closed-form check: 60 alternating one-second returns have zero
# drift and sigma = ln((P+A)/P). Decimal avoids the source's float cancellation.
precise = {}
for remaining in (0, 1, 29, 59, 60, 200, 300):
    for price in (100_000_000_000, 9_000_000_000_000):
        for amplitude in (1, 10, 100, 1000, 10000, 100000, 1000000, 10000000, 100000000):
            c = copy.deepcopy(base)
            c["id"] = f"near-constant-{remaining}-{price}-{amplitude}"
            c["now_ms"] = (c["start_s"]+300-remaining)*1000
            c["spot"] = [[c["now_ms"]-(60-i)*1000,price+(amplitude if i%2 else 0)] for i in range(61)]
            with localcontext() as ctx:
                ctx.prec = 60
                sigma = (Decimal(price+amplitude)/Decimal(price)).ln()
                if remaining >= 60:
                    mean = Decimal(price)
                    variance = Decimal(remaining)-Decimal("39.5")
                else:
                    mean = Decimal(price)+Decimal(((61-remaining)//2)*amplitude)/60
                    variance = max(Decimal("0.01"), Decimal(remaining)**3/10800)
                sd = sigma*Decimal(price)*variance.sqrt()
                ref = round(mean+sd*Decimal("0.7"))
                z = float((mean-Decimal(ref))/sd)
                precise[c["id"]] = round(.5*(1+math.erf(z/math.sqrt(2)))*1e12)
            c["twap"] = [[c["start_s"]*1000-500,ref]]
            c["shrink_ppt"] = 0
            cases.append(c)
for stride in (1, 500, 1000, 2500, 2501):
    variant(f"sigma-stride-{stride}ms", lambda c, stride=stride: c.__setitem__("spot", [[c["now_ms"]-(60-i)*stride,p] for i,(_,p) in enumerate(c["spot"])]))
for stride in (1, 2500):
    variant(f"wide-price-ratio-{stride}ms", lambda c, stride=stride: c.__setitem__("spot", [[c["now_ms"]-(60-i)*stride,10_000_000_000_000 if i%2 else 1] for i in range(61)]))

with tempfile.TemporaryDirectory(prefix="pm-strategy-model-") as tmp:
    path = Path(tmp) / "cases.json"
    path.write_text(json.dumps(dict(version=1, cases=cases), separators=(",", ":")))
    call = subprocess.run([str(args.binary.resolve()), "strategy-model", str(path)], capture_output=True, text=True, timeout=120)
    assert call.returncode == 0, call.stderr
    result = json.loads(call.stdout)
    assert result["scope"] == "fair-value-component" and result["strategy_runtime"] is False
    assert len(result["cases"]) == len(cases)
    maximum = dict(probability_ppt=0, fair_value_ppt=0, sigma_ppt=0, expected_micros=0, sd_micros=0)
    ready = missing = bounded = 0
    decimal_error = source_low_vol_error = 0
    low_vol_differences = []
    for c, actual in zip(cases, result["cases"]):
        assert actual["id"] == c["id"]
        if any(not 1 <= p <= 10_000_000_000_000 for _, p in c["spot"] + c["twap"]):
            # The pinned Python accepts arbitrary finite prices; the Rust contract is bounded.
            assert actual["status"] == "unavailable" and actual["reason"] == "Range", (c["id"], actual)
            bounded += 1
            continue
        expected = reference(c)
        if expected is None:
            assert actual["status"] == "unavailable", (c["id"], actual)
            missing += 1
            continue
        assert actual["status"] == "ready", (c["id"], actual, expected)
        ready += 1
        if c["id"] in precise:
            decimal_error = max(decimal_error,abs(actual["probability_ppt"]-precise[c["id"]]))
            error = abs(actual["probability_ppt"]-round(expected["p_up"]*1e12))
            source_low_vol_error = max(source_low_vol_error,error)
            assert abs(actual["probability_ppt"]-precise[c["id"]]) <= 100_000, (c["id"],actual,precise[c["id"]])
            assert actual["fair_value_ppt"] == actual["probability_ppt"]
            if error > 100_000:
                low_vol_differences.append(dict(id=c["id"],source_error_ppt=error,
                    decimal_error_ppt=abs(actual["probability_ppt"]-precise[c["id"]]),
                    reason="source binary-float log and price subtraction lose precision; checked against 60-digit Decimal closed form"))
            continue
        p = expected["p_up"]
        s = c["shrink_ppt"] / 1_000_000_000_000
        fv = (1-s)*p + s*(c["bid_pips"]+c["ask_pips"])/20000
        values = dict(probability_ppt=round(p*1_000_000_000_000), fair_value_ppt=round(fv*1_000_000_000_000),
                      sigma_ppt=round(ns["sigma_timed"](SimpleNamespace(_lock=contextlib.nullcontext(), _spot_hist={"btc/usd": [(t, p/1_000_000) for t,p in c["spot"]]}), "btc/usd")*1_000_000_000_000),
                      expected_micros=round(expected["expected"]*1_000_000), sd_micros=round(expected["sd"]*1_000_000))
        for name, value in values.items():
            error = abs(actual[name]-value)
            maximum[name] = max(maximum[name], error)
        assert abs(actual["probability_ppt"]-values["probability_ppt"]) <= 100_000, (c["id"], actual, values)
        assert abs(actual["fair_value_ppt"]-values["fair_value_ppt"]) <= 100_001, (c["id"], actual, values)
        assert abs(actual["sigma_ppt"]-values["sigma_ppt"]) <= 64, (c["id"],actual,values)
        assert abs(actual["expected_micros"]-values["expected_micros"]) <= 4, (c["id"],actual,values)
        assert abs(actual["sd_micros"]-values["sd_micros"]) <= 20_000, (c["id"],actual,values)
        assert actual["remaining_s"] == expected["remaining"]
    report = dict(scope="fair-value-component", strategy_runtime=False, calibrated=False, seed=71327,
                  cases=len(cases), ready=ready, unavailable=missing, out_of_contract=bounded,
                  max_observed_absolute_errors=maximum,
                  near_constant_cases=len(precise),near_constant_max_decimal_error_ppt=decimal_error,
                  near_constant_max_source_error_ppt=source_low_vol_error,
                  low_volatility_documented_differences=low_vol_differences,
                  probability_tolerance_ppt=100_000, input_sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                  rust_output_sha256=hashlib.sha256(call.stdout.encode()).hexdigest(),
                  source_manifest_sha256=hashlib.sha256((source/"provenance.json").read_bytes()).hexdigest(),
                  engine_sha256=hashlib.sha256(args.binary.read_bytes()).hexdigest())
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2)+"\n")
    summary = dict(report)
    summary["low_volatility_documented_difference_count"] = len(summary.pop("low_volatility_documented_differences"))
    print(json.dumps(summary))
