#!/usr/bin/env python3
"""Compare Rust's Dual MM and WVM paper intentions against the pinned source."""

import argparse
from collections import Counter
from decimal import Decimal, ROUND_FLOOR
import json
import math
from pathlib import Path
import random
import subprocess
import tempfile
from types import SimpleNamespace

from compare_paper_signals import load_functions

MICRO = 1_000_000
PPT = 1_000_000_000_000


def oracle(repo):
    clock = SimpleNamespace(time=lambda: 40)
    account = load_functions(repo / "paper/paper_account.py", ("dec", "grid_down", "valid_order", "fresh_book"),
                             dict(Decimal=Decimal, ROUND_FLOOR=ROUND_FLOOR, math=math,
                                  credited=lambda con: 0, EXECUTION="signal_fill"))
    mm = load_functions(repo / "mm_simulation.py", ("room", "valid_fv", "cancel_all"),
                        dict(TOTAL_COST=200, TOTAL_NET=40, time=clock, FV_MAX_AGE=10, LATENCY=.25))
    return load_functions(repo / "paper/signal_paper.py", ("quote", "taker"),
                          dict(account=SimpleNamespace(**account), sim=SimpleNamespace(**mm), time=clock))


def samples():
    rng = random.Random(20261204)
    for strategy, role in (("dual_mm", "maker"), ("wvm", "maker"), ("wvm", "taker")):
        for i in range(1_200):
            tick = rng.choice((10, 100))
            bid = rng.randint(2, (10_000 // tick) - 6) * tick
            ask = bid + rng.randint(1, 5) * tick
            fair = rng.randint(100, 9_900) * 100_000_000
            position = dict(market=1, up_micros=rng.randint(0, 30) * MICRO,
                            down_micros=rng.randint(0, 30) * MICRO,
                            cost_micros=rng.randint(0, 30) * MICRO)
            reserves = [dict(id=1, market=2, outcome="Up", remaining_micros=5 * MICRO,
                             unit_cost_ppt=PPT // 2, cancel_ready_ms=None)] if i % 3 == 0 else []
            positions = [position, dict(market=2, up_micros=10 * MICRO, down_micros=10 * MICRO,
                                        cost_micros=13 * MICRO)]
            request = dict(kind="signal_paper", strategy=strategy, role=role, bbo_at_ms=39_900,
                           tick_pips=tick, minimum_micros=5 * MICRO,
                           fee_rate_ppm=rng.choice((10_000, 50_000)), credits_micros=0,
                           elapsed_ms=40_000,
                           taker_taken=(role == "taker" and i % 11 == 0), delta_ppt=PPT // 100,
                           min_maker_edge_ppt=(PPT // 100 if strategy == "wvm" else 0),
                           min_taker_edge_ppt=PPT // 50, base_qty_micros=5 * MICRO,
                           initial_cash_micros=5000 * MICRO)
            yield dict(id=f"{strategy}/{role}/{i}",
                       context=dict(market=1, outcome=rng.choice(("Up", "Down")),
                                    now_ms=40_000, fair_value_ppt=fair, fair_value_at_ms=39_500),
                       portfolio=dict(positions=positions, reservations=reserves,
                                      realized_micros=rng.choice((0, -300, -4_995)) * MICRO),
                       book=dict(bid_pips=bid, ask_pips=ask, bid_size_micros=None,
                                 ask_size_micros=None, depth_at_ms=None),
                       limits=dict(market_net_micros=20 * MICRO, market_cost_micros=100 * MICRO,
                                   total_net_micros=40 * MICRO, total_cost_micros=200 * MICRO),
                       request=request)


def expected(case, signal):
    request, context, book, portfolio = (case[name] for name in ("request", "context", "book", "portfolio"))
    src = portfolio["positions"][0]
    side = context["outcome"]
    fv = context["fair_value_ppt"] / PPT
    tick = request["tick_pips"] / 10_000
    bid, ask = book["bid_pips"] / 10_000, book["ask_pips"] / 10_000
    class Database:
        def execute(self, sql):
            if "GROUP BY" in sql:
                return SimpleNamespace(fetchall=lambda: [(p["market"], "BTC5", (p["up_micros"] - p["down_micros"]) / MICRO,
                                                          p["cost_micros"] / MICRO) for p in portfolio["positions"]])
            return SimpleNamespace(fetchone=lambda: [portfolio["realized_micros"] / MICRO])

    local = SimpleNamespace(shares={"Up": src["up_micros"] / MICRO, "Down": src["down_micros"] / MICRO},
                            cost={"Up": src["cost_micros"] / MICRO, "Down": 0}, orders={}, retiring=[], pending_take={},
                            fv=fv, fv_ts=context["fair_value_at_ms"] / 1000, market={"tokens":{"Up":"Up","Down":"Down"},
                            "tick":tick, "min_order_size":request["minimum_micros"] / MICRO},
                            series={"fee":request["fee_rate_ppm"] / MICRO}, taken={side} if request["taker_taken"] else set())
    local.portfolio = [local, SimpleNamespace(orders={index: dict(side=r["outcome"], remaining=r["remaining_micros"] / MICRO,
                                                              price=r["unit_cost_ppt"] / PPT)
                                                     for index, r in enumerate(portfolio["reservations"])}, retiring=[])]
    action = None

    def save(price, qty, reason):
        nonlocal action
        action = dict(price_pips=round(price * 10_000), size_micros=round(qty * MICRO), reason=reason)
        return "submitted"

    signal["record_buy"] = lambda st, con, prefix, side, price, qty, role, rate, now, reason: save(price, qty, reason)
    signal["submit_buy"] = lambda st, con, prefix, side, price, qty, role, now, reason, book, execution: save(price, qty, reason)
    feed = SimpleNamespace(book=lambda token: dict(bid=bid, ask=ask, ts=request["bbo_at_ms"] / 1000) if token == side else None)
    clip = request["base_qty_micros"] / MICRO
    if request["role"] == "maker":
        signal["quote"](local, feed, Database(), "wvm" if request["strategy"] == "wvm" else "mm", 40,
                        request["delta_ppt"] / PPT, clip, 20, 100, request["min_maker_edge_ppt"] / PPT)
    else:
        signal["taker"](local, feed, Database(), 40, clip, 20, 100, request["min_taker_edge_ppt"] / PPT)
    return action


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python-repo", type=Path, required=True)
    parser.add_argument("--dual-python-repo", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    sources = {"wvm":oracle(args.python_repo), "dual_mm":oracle(args.dual_python_repo)}
    batch = list(samples())
    with tempfile.TemporaryDirectory(prefix="paper-mm-") as directory:
        path = Path(directory) / "cases.json"
        path.write_text(json.dumps(dict(version=1, cases=batch)))
        replies = json.loads(subprocess.check_output([args.binary, "strategy-decision", path], text=True))["cases"]
    actions, mismatches = Counter(), []
    for case, reply in zip(batch, replies, strict=True):
        decision = expected(case, sources[case["request"]["strategy"]])
        if decision:
            actions[case["id"].rsplit("/", 1)[0]] += 1
        if reply != dict(id=case["id"], status="ready", decision=decision):
            mismatches.append(dict(input=case, expected=decision, received=reply))
    print(json.dumps(dict(cases=len(batch), actions=actions, mismatch_count=len(mismatches),
                         mismatches=mismatches[:10]), indent=2))
    return int(bool(mismatches))


if __name__ == "__main__":
    raise SystemExit(main())
