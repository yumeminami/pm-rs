#!/usr/bin/env python3
"""Compare the three BTC5 paper decisions without importing any strategy service."""

import argparse
import ast
from collections import Counter
from dataclasses import dataclass
from decimal import Decimal, ROUND_CEILING, ROUND_FLOOR
from hashlib import sha256
import json
import math
from pathlib import Path
import random
import subprocess
import tempfile
from types import SimpleNamespace

SIDES = ("Up", "Down")
PROFILES = ("bosona-g2", "dsp-hydrogen", "ask-for-approval")


def load_functions(path, names, scope):
    source = ast.parse(path.read_bytes(), filename=str(path))
    found = [node for node in source.body if getattr(node, "name", None) in names]
    if {node.name for node in found} != set(names):
        raise ValueError(f"missing source functions in {path}")
    exec(compile(ast.Module(body=found, type_ignores=[]), str(path), "exec"), scope)
    return scope


def oracle(repo):
    sources = ("paper/paper_account.py", "strategies/replica_rules.py", "strategies/ask_v3.py")
    account = load_functions(repo / sources[0], ("dec", "fee_micros", "fee", "grid_down"),
                             dict(Decimal=Decimal, ROUND_CEILING=ROUND_CEILING,
                                  ROUND_FLOOR=ROUND_FLOOR, MICRO=1_000_000))
    scope = dict(account=SimpleNamespace(**account), dataclass=dataclass, math=math, SIDES=SIDES)
    replicas = load_functions(repo / sources[1], ("Buy", "bosona", "hydrogen"), dict(scope))
    ask = load_functions(repo / sources[2], ("Action", "decide"), dict(scope))
    return dict(zip(PROFILES, (replicas["bosona"], replicas["hydrogen"], ask["decide"]))), {
        src: sha256((repo / src).read_bytes()).hexdigest() for src in sources}


def case(profile, tag, elapsed, quotes, inventory, tick, rate, *, age=None, halted=False):
    positions = {outcome.lower(): dict(bid_pips=quote[0], ask_pips=quote[1],
                 shares_micros=shares, cost_picos=cost)
                 for outcome, quote, (shares, cost) in zip(SIDES, quotes, inventory)}
    settings = {"kind": profile}
    if profile == "ask-for-approval":
        settings.update(duration_ms=300_000, action_age_ms=age, interval_ms=5_000,
                        halted=halted, minimum_micros=5_000_000, clip_micros=30_000_000,
                        hedge_ratio_ppm=750_000, direction_ppm=550_000, pair_target_pips=9950,
                        take_profit_pips=500, stop_loss_pips=800, flatten_before_ms=15_000)
    return dict(id=f"{profile}/{tag}", elapsed_ms=elapsed, tick_pips=tick,
                fee_rate_ppm=rate, profile=settings, **positions)


def holding(shares_micros, average_pips):
    return shares_micros, shares_micros * average_pips * 100


def synthetic():
    rng = random.Random(20261203)
    inventory = [(holding(0, 0), holding(0, 0)), (holding(5_000_000, 3400), holding(0, 0)),
                 (holding(0, 0), holding(12_345_600, 6500)),
                 (holding(30_000_000, 5200), holding(22_500_000, 4000)),
                 (holding(45_020_000, 9100), holding(45_520_000, 500))]
    times = [0, 2999, 3000, 3999, 4000, 5000, 13_000, 29_999, 30_000, 239_999,
             240_000, 269_999, 270_000, 285_000, 287_999, 288_000, 289_999, 290_000,
             299_999, 300_000]
    quotes = [((3000, 3100), (6500, 6600)), ((4900, 5000), (4900, 5100)),
              ((5000, 5100), (3700, 3800)), ((700, 900), (9000, 9100)),
              ((5700, 5800), (5800, 5900)), ((3000, 3100), (3200, 3300))]
    for name in PROFILES:
        for index, elapsed in enumerate(times):
            for j, book in enumerate(quotes):
                for k, position in enumerate(inventory):
                    yield case(name, f"boundary-{index}-{j}-{k}", elapsed, book, position, 100, 50_000)
        for index in range(600):
            tick = rng.choice([10, 100])
            bids = [rng.randrange(1, 10_000 // tick - 8) * tick for _ in SIDES]
            book = [(bid, bid + rng.randint(1, 8) * tick) for bid in bids]
            position = [holding(rng.randrange(0, 5000) * 10_000, rng.randrange(1, 100) * 100)
                        for _ in SIDES] if rng.random() > .4 else inventory[0]
            yield case(name, f"random-{index}", rng.randrange(0, 300_000), book, position, tick,
                       rng.choice([10_000, 50_000]), age=rng.choice([None, 4999, 5000, 9000]),
                       halted=rng.random() < .1)


def recorded(path):
    for index, line in enumerate(path.read_text().splitlines()):
        row = json.loads(line)
        books = [row["books"].get(outcome) for outcome in SIDES]
        if any(not book or book.get("bid") is None or book.get("ask") is None
               or not 0 < book["bid"] < book["ask"] < 1
               or not 0 <= row["now"] - book["ts"] <= 2 for book in books):
            continue
        quotes = [(round(book["bid"] * 10_000), round(book["ask"] * 10_000)) for book in books]
        elapsed = math.floor((row["now"] - row["window"]) * 1000)
        actual = row.get("inventory")
        if actual is None:
            inventory = [(holding(0, 0), holding(0, 0)),
                         (holding(15_000_000, 4400), holding(5_430_000, 3700)),
                         (holding(0, 0), holding(5_000_000, 5700))]
            profiles = PROFILES
        else:
            inventory = [[(round(actual[f"{side.lower()}_shares"] * 1_000_000),
                           round(actual[f"{side.lower()}_cost"] * 1_000_000_000_000)) for side in SIDES]]
            profiles = (row["profile"],)
        for name in profiles:
            for j, position in enumerate(inventory):
                yield case(name, f"recorded-{index}-{j}", elapsed, quotes, position,
                           round(row["tick"] * 10_000), round(row["fee_rate"] * 1_000_000))


def expected(functions, sample):
    settings = sample["profile"]
    name = settings["kind"]
    legs = {outcome: sample[outcome.lower()] for outcome in SIDES}
    shares = {outcome: leg["shares_micros"] / 1_000_000 for outcome, leg in legs.items()}
    costs = {outcome: leg["cost_picos"] / 1_000_000_000_000 for outcome, leg in legs.items()}
    books = {outcome: dict(bid=leg["bid_pips"] / 10_000, ask=leg["ask_pips"] / 10_000)
             for outcome, leg in legs.items()}
    elapsed = sample["elapsed_ms"] / 1000
    rate = sample["fee_rate_ppm"] / 1_000_000
    if name == "ask-for-approval":
        now = 500.0
        age = settings["action_age_ms"]
        actions = functions[name](shares, costs, books, int(elapsed), 300,
                                  None if age is None else now - age / 1000,
                                  settings["halted"], now, rate=rate)
    else:
        actions = functions[name](shares, costs, books, elapsed, sample["tick_pips"] / 10_000, rate)
    return [dict(outcome=a.outcome, side=getattr(a, "side", "BUY"), role=a.role,
                 price_pips=round(a.price * 10_000), size_micros=round(a.size * 1_000_000), reason=a.reason)
            for a in actions]


def compare(binary, functions, samples):
    counts, actions = Counter(), Counter()
    mismatches = []
    with tempfile.TemporaryDirectory(prefix="pm-paper-signals-") as temp:
        path = Path(temp) / "cases.json"
        for start in range(0, len(samples), 2_000):
            batch = samples[start:start + 2_000]
            path.write_text(json.dumps(dict(version=1, cases=batch)))
            raw = subprocess.check_output([binary, "paper-signals", path], text=True)
            actual = json.loads(raw)["cases"]
            for sample, candidate in zip(batch, actual, strict=True):
                want = expected(functions, sample)
                name = sample["profile"]["kind"]
                counts[name] += 1
                actions[name] += len(want)
                if candidate != dict(id=sample["id"], actions=want):
                    mismatches.append(dict(sample=sample, expected=want, actual=candidate))
    return dict(cases=counts, actions=actions, mismatch_count=len(mismatches), mismatches=mismatches[:10])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python-repo", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--capture", type=Path)
    parser.add_argument("--observations", type=Path,
                        help="Export of recorded books and pre-decision inventory from replica_observations")
    args = parser.parse_args()
    functions, fingerprints = oracle(args.python_repo)
    report = dict(fingerprints=fingerprints, synthetic=compare(args.binary, functions, list(synthetic())))
    if args.capture:
        report["recorded"] = compare(args.binary, functions, list(recorded(args.capture)))
    if args.observations:
        report["observed_inventory"] = compare(args.binary, functions, list(recorded(args.observations)))
    print(json.dumps(report, indent=2))
    return int(any(section["mismatch_count"] for name, section in report.items() if name != "fingerprints"))


if __name__ == "__main__":
    raise SystemExit(main())
