#!/usr/bin/env python3
"""Search paper drawdown limits using common random paths across the grid."""

import argparse
import json
import math
import random
from pathlib import Path

TRADES = 1000
PPM = 1_000_000


def scenario(card):
    """Use the full listed market range, constrained by the card's rules.

    One pip is the smallest positive price on the runtime price grid.
    For takers use the highest listed fee (conservative for mixed assets),
    model=1 and midpoint=1-min_edge, with paid price at least midpoint.
    The gate bounds the ask and realised fills. For a maker pair the other
    leg costs at least one pip and the pair must satisfy the lock margin.
    """
    edge = float(card["gate"]["e_min"])
    params = card["params"]
    assert card["market_filter"] == "listed asset up/down windows"
    if card["maker_taker"] == "maker":
        high = min(PPM - params["discount_ppm"],
                   (9999 - params["lock_margin_pips"]) * 100)
        return 0.0001, min(high / PPM, 0.95), 0
    minutes = card["horizons"][0] // 60
    rate = max(float(card["fee_expectation"][f"{asset}_{minutes}m"]["rate"])
               for asset in card["assets"])
    shrink = float(card["gate"]["shrink"])
    midpoint = 1 - params["min_edge_ppm"] / PPM
    high = next(pip for pip in range(9500, 0, -1)
                if (1 - shrink) + shrink * midpoint - pip / 10000
                - rate * (pip / 10000) * (1 - pip / 10000) >= edge)
    return 0.0001, high / 10000, rate


def simulate(card, paths, seed):
    low, high, rate = scenario(card)
    rng = random.Random(seed)
    b0 = card["sizing"]["b0_usd"] * PPM
    stake = b0 * float(card["sizing"]["stake_pct"]) / 100
    min_shares = card["sizing"]["min_shares"] * PPM
    rows = []
    for stop in range(15, 61, 5):
        throttle = stop // 2
        stop_ppm = stop * 10000
        throttle_ppm = throttle * 10000
        stopped = 0
        rng.seed(seed)
        for _ in range(paths):
            equity = peak = b0
            throttled = False
            for _ in range(TRADES):
                price = low + (high - low) * rng.random()
                win = rng.random() < price + 0.05
                if equity is None:
                    continue
                shares = math.floor(stake * (0.5 if throttled else 1) / price)
                if shares < min_shares:
                    continue
                equity += (shares if win else 0) - math.ceil(shares * price)
                equity -= math.ceil(shares * rate * price * (1 - price))
                peak = max(peak, equity)
                dd = (peak - equity) * PPM // peak
                if dd >= stop_ppm:
                    stopped += 1
                    equity = None
                else:
                    throttled = dd >= throttle_ppm or (throttled and 2 * dd >= throttle_ppm)
        rows.append({"stop": stop, "throttle": throttle, "p_stop": stopped / paths})
        if stopped * 10 <= paths:
            break
    return {"id": card["id"], "seed": seed, "paths": paths, "trades": TRADES,
            "price_range": [low, high], "fee_rate": rate, "grid": rows,
            "selected": rows[-1] if stopped * 10 <= paths else None}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("card", type=Path)
    parser.add_argument("--paths", default=20000, type=int)
    parser.add_argument("--seed", default=0, type=int)
    args = parser.parse_args()
    if args.paths < 1:
        parser.error("--paths must be positive")
    result = simulate(json.loads(args.card.read_text(encoding="utf-8")), args.paths, args.seed)
    print(json.dumps(result))
    raise SystemExit(result["selected"] is None)
