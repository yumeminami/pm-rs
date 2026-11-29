#!/usr/bin/env python3
"""Offline decision comparison with pinned r4 source; no service imports or live I/O.

SQLite is in-memory and contains only synthetic positions. The original quote,
room and taker_check functions run with controlled clocks and stubbed books.
Rust FOK proposals are compared with Python eligibility, not credited as fills.
"""
import argparse
import hashlib
import json
import random
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/release/pm-engine"))
parser.add_argument("--output", type=Path)
args = parser.parse_args()
from strategy_oracle import policy_reference as reference, source


rng = random.Random(81328)
cases = []
NOW = 1_800_000_100_000


def base(kind, index):
    side = rng.choice(["Up", "Down"])
    bid = rng.choice([2000, 3000, 4000, 5000, 6000, 7000])
    ask = bid+rng.choice([50, 100, 200, 300])
    f = (bid if kind == "maker" else ask)*100_000_000+rng.randrange(-15, 80)*1_000_000_000
    c = dict(id=f"{kind}-{index}", context=dict(market=1, outcome=side, now_ms=NOW,
             fair_value_ppt=f if side == "Up" else 1_000_000_000_000-f,
             fair_value_at_ms=NOW-rng.choice([0, 0, 0, 1000, 9999, 10000, 10001, -1])),
             portfolio=dict(positions=[], reservations=[], realized_micros=rng.choice([0, 0, -50_000_000, -195_000_000, 20_000_000])),
             book=dict(bid_pips=bid, ask_pips=ask, bid_size_micros=10_000_000,
                       ask_size_micros=rng.choice([2_000_000, 5_000_000, 20_000_000]),
                       depth_at_ms=NOW-rng.choice([0, 0, 500, 2000, 2001])),
             limits=dict(market_net_micros=20_000_000, market_cost_micros=100_000_000,
                         total_net_micros=40_000_000, total_cost_micros=200_000_000),
             request=dict(kind=kind, min_edge_ppt=0 if kind == "maker" else 20_000_000_000,
                          base_qty_micros=5_000_000, old_maker=None))
    for market in range(1, 4):
        up, down = rng.randrange(9)*1_000_000, rng.randrange(9)*1_000_000
        c["portfolio"]["positions"].append(dict(market=market, up_micros=up, down_micros=down, cost_micros=(up+down)*rng.randrange(2, 9)//10))
    if kind == "maker":
        c["request"].update(delta_ppt=10_000_000_000, expires_ms=1_800_000_270_000)
    else:
        c["request"].update(fee_rate_ppt=rng.choice([10_000_000_000, 50_000_000_000]), pending=None, already_taken=False)
    return c


def reserve(c, id, market, side, qty, price, cancel=None):
    c["portfolio"]["reservations"].append(dict(id=id, market=market, outcome=side,
        remaining_micros=qty, unit_cost_ppt=price, cancel_ready_ms=cancel))


for kind, count in (("maker", 700), ("taker", 700)):
    for index in range(count):
        c = base(kind, index)
        req, side = c["request"], c["context"]["outcome"]
        if kind == "maker" and index % 2:
            req["min_edge_ppt"] = 10_000_000_000
            # Test WVM's maker edge away from decimal ties; ties have named cases below.
            c["context"]["fair_value_ppt"] += 123_000
        if index % 3 == 0:
            req["old_maker"] = 1
            reserve(c, 1, 1, side, rng.randrange(1, 9)*1_000_000,
                    (c["book"]["bid_pips"]-rng.choice([0, 0, 100]))*100_000_000)
        for j in range(index % 4):
            reserve(c, 10+j, rng.randrange(1, 4), rng.choice(["Up", "Down"]), rng.randrange(1, 6)*1_000_000,
                    rng.randrange(1, 9)*100_000_000_000, rng.choice([None, NOW-1, NOW, NOW+1]))
        if kind == "taker":
            req["already_taken"] = index % 13 == 0
            if index % 2 == 0:
                limit = c["book"]["ask_pips"]+rng.choice([-100, 0, 100])
                req["pending"] = dict(reservation_id=2, limit_pips=limit, ready_ms=NOW+rng.choice([-250, 0, 1]))
                unit = limit*100_000_000+req["fee_rate_ppt"]*limit*(10000-limit)//100_000_000
                reserve(c, 2, 1, side, rng.randrange(1, 8)*1_000_000, unit)
        if index % 19 == 0: c["book"]["bid_size_micros"] = None
        if index % 23 == 0: c["book"]["ask_size_micros"] = None
        if index % 31 == 0: c["book"]["ask_pips"] = None
        if index % 37 == 0: c["context"]["fair_value_ppt"] = None
        cases.append(c)


def clean(kind, name):
    c = base(kind, name)
    c["id"] = name
    c["context"].update(outcome="Up", fair_value_ppt=600_000_000_000, fair_value_at_ms=NOW)
    c["portfolio"].update(realized_micros=0, reservations=[],
        positions=[dict(market=1, up_micros=0, down_micros=0, cost_micros=0)])
    c["book"].update(bid_pips=4000, ask_pips=4500, bid_size_micros=10_000_000,
                     ask_size_micros=10_000_000, depth_at_ms=NOW)
    c["request"]["old_maker"] = None
    if kind == "taker": c["request"].update(fee_rate_ppt=50_000_000_000, pending=None, already_taken=False)
    return c


# Named boundary changes are checked exactly, not hidden by a mismatch tolerance.
differences = {
    "decimal-round-tie": ("price_or_edge_not_at_visible_bid", "Quoted", "decimal ties-to-even replaces binary float rounding"),
    "decimal-edge-tie": ("price_or_edge_not_at_visible_bid", "Quoted", "exact decimal edge equality replaces binary float comparison"),
    "submicro-quantity": ("quoted", "RiskLimit", "less than one share micro cannot become an executable quantity"),
    "future-depth": ("filled", "FokFailed", "future depth is rejected; Python lacks this causal check"),
}
c = clean("maker", "decimal-round-tie")
c["context"]["fair_value_ppt"] = 501_500_000_000
c["book"].update(bid_pips=4920, ask_pips=5200)
cases.append(c)
c = clean("maker", "decimal-edge-tie")
c["context"]["fair_value_ppt"] = 210_000_000_000
c["book"].update(bid_pips=2000, ask_pips=2200)
c["request"].update(delta_ppt=0, min_edge_ppt=10_000_000_000)
cases.append(c)
c = clean("maker", "submicro-quantity")
c["limits"]["market_cost_micros"] = 2
reserve(c,10,1,"Down",3,600_000_000_000)
cases.append(c)
for name, edit in (
    ("future-depth", lambda c: c["book"].update(depth_at_ms=NOW+1)),
    ("maturity-exact", lambda c: None),
    ("depth-before-ready", lambda c: c["book"].update(depth_at_ms=NOW-1)),
    ("depth-insufficient", lambda c: c["book"].update(ask_size_micros=4_999_999)),
    ("depth-unknown", lambda c: c["book"].update(ask_size_micros=None)),
    ("price-worsened", lambda c: c["book"].update(ask_pips=4501)),
):
    c = clean("taker", name)
    c["request"]["pending"] = dict(reservation_id=2, limit_pips=4500, ready_ms=NOW)
    reserve(c,2,1,"Up",5_000_000,462_375_000_000)
    edit(c)
    cases.append(c)


reason_map = dict(invalid_fv="InvalidFv", missing_book="MissingBook",
    price_or_edge_not_at_visible_bid="PriceOrEdge", missing_or_stale_depth="StaleDepth",
    risk_limit="RiskLimit", quoted="Quoted", cancel_pending="CancelPending",
    already_taken="AlreadyTaken", latency_wait="LatencyWait", missing_ask="MissingAsk",
    insufficient_edge="InsufficientEdge", submitted_pending="SubmittedPending",
    fok_price_depth_or_risk_failed="FokFailed", filled="FokProposed")
counts = Counter()
max_qty_error = 0
documented_differences = []
with tempfile.TemporaryDirectory(prefix="pm-strategy-policy-") as tmp:
    path = Path(tmp)/"cases.json"
    path.write_text(json.dumps(dict(version=1, cases=cases), separators=(",", ":")))
    call = subprocess.run([str(args.binary.resolve()), "strategy-decision", str(path)], capture_output=True, text=True, timeout=120)
    assert call.returncode == 0, call.stderr
    result = json.loads(call.stdout)
    assert result["scope"] == "single-outcome-policy" and result["strategy_runtime"] is False
    assert len(result["cases"]) == len(cases)
    for c, actual in zip(cases, result["cases"]):
        expected = reference(c)
        assert actual["id"] == c["id"] and actual["status"] == "ready", (c, actual)
        d = actual["decision"]
        if c["id"] in differences:
            py_reason, rust_reason, why = differences[c["id"]]
            assert (expected["reason"],d["reason"]) == (py_reason,rust_reason), (c["id"],d,expected)
            assert d["cancel"] is None
            if c["id"] in ("decimal-round-tie", "decimal-edge-tie"):
                assert d["keep"] is None and d["place"]["qty_micros"] == 5_000_000
                assert d["place"]["price_pips"] == c["book"]["bid_pips"]
            elif c["id"] == "submicro-quantity":
                assert d["place"] is None and 0 < expected["place"]["remaining"] < .000001
            else:
                assert d["proposal"] is None and d["consume_pending"] == 2 and expected["fill"]
            documented_differences.append(dict(id=c["id"],python=py_reason,rust=rust_reason,reason=why))
            continue
        assert d["reason"] == reason_map[expected["reason"]], (c["id"], c, d, expected)
        counts[c["request"]["kind"]+":"+d["reason"]] += 1
        cancel = dict(id=c["request"]["old_maker"], ready_ms=NOW+250) if expected["cancel"] else None
        assert d["cancel"] == cancel, (c["id"], d, expected)
        if c["request"]["kind"] == "maker":
            assert d["keep"] == expected["keep"]
            p, q = d["place"], expected["place"]
            assert (p is None) == (q is None), (c["id"], p, q)
            if p:
                assert p["price_pips"] == round(q["price"]*1e4)
                assert p["ready_ms"] == round(q["ready"]*1000) and p["expires_ms"] == round(q["expires"]*1000)
                assert p["queue_micros"] == round(q["queue"]*1e6)
                max_qty_error = max(max_qty_error, abs(p["qty_micros"]-q["remaining"]*1e6))
                assert abs(p["qty_micros"]-q["remaining"]*1e6) <= 1.01, (c["id"], p, q)
        else:
            assert d["consume_pending"] == expected["consume_pending"], (c["id"], d, expected)
            p = d["proposal"]
            if expected["pending"]:
                q = expected["pending"]
                assert p and p["kind"] == "pending" and p["limit_pips"] == round(q["price"]*1e4)
                assert p["ready_ms"] == round(q["ready"]*1000)
                assert abs(p["unit_cost_ppt"]-q["unit_cost"]*1e12) <= 1.01
                max_qty_error = max(max_qty_error, abs(p["qty_micros"]-q["remaining"]*1e6))
                assert abs(p["qty_micros"]-q["remaining"]*1e6) <= 1.01
            elif expected["fill"]:
                price, qty, fee = expected["fill"]
                assert p and p["kind"] == "fok_proposal" and p["ask_pips"] == round(price*1e4)
                assert p["limit_pips"] == c["request"]["pending"]["limit_pips"]
                assert abs(p["qty_micros"]-qty*1e6) <= 1.01
            else:
                assert p is None
    report = dict(scope="single-outcome-policy", strategy_runtime=False, calibrated=False,
                  seed=81328, cases=len(cases), decisions=dict(sorted(counts.items())),
                  documented_differences=documented_differences,
                  max_quantity_error_micros=max_qty_error,
                  input_sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                  rust_output_sha256=hashlib.sha256(call.stdout.encode()).hexdigest(),
                  source_manifest_sha256=hashlib.sha256((source/"provenance.json").read_bytes()).hexdigest(),
                  engine_sha256=hashlib.sha256(args.binary.read_bytes()).hexdigest())
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2)+"\n")
    print(json.dumps(report))
