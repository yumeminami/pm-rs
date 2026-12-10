#!/usr/bin/env python3
"""Replay independent buy opportunities on recorder receive time. Inputs are public books,
Gamma resolution metadata and WVM decision-time valuations. Money is in US dollars.
"""

import argparse
import csv
import gzip
import json
import re
from decimal import Decimal
from pathlib import Path

HEADER = re.compile(
    rb'^\{"sequence":(\d+),"received_ns":(\d+),"received_monotonic_ns":\d+,'
    rb'"kind":"([^"]+)"(?:,"connection":(\d+))?'
)
SCALE = 10**12


def fixed(text, scale):
    value = Decimal(str(text)) * scale
    if value != value.to_integral_value() or value < 0:
        raise ValueError("unexpected book precision")
    return int(value)


def apply(books, event, tokens, received):
    kind = event.get("event_type")
    source = int(event.get("timestamp") or 0)
    token = event.get("asset_id")
    if kind == "book" and token in tokens:
        sides = [
            {
                fixed(level["price"], 10000): fixed(level["size"], 10**6)
                for level in event[key]
                if Decimal(level["size"]) > 0
            }
            for key in ("bids", "asks")
        ]
        bids, asks = sides
        books[token] = (
            bids,
            asks,
            max(bids, default=0),
            min(asks, default=10000),
            source,
            received,
        )
    elif kind == "price_change":
        for level in event["price_changes"]:
            token = level["asset_id"]
            if token not in books:
                continue
            bids, asks, _, _, previous, _ = books[token]
            if source < previous:
                del books[token]
                continue
            side = {"BUY": bids, "SELL": asks}[level["side"]]
            price, qty = fixed(level["price"], 10000), fixed(level["size"], 10**6)
            if qty:
                side[price] = qty
            else:
                side.pop(price, None)
            books[token] = (
                bids,
                asks,
                fixed(level["best_bid"], 10000),
                fixed(level["best_ask"], 10000),
                source,
                received,
            )


def measure(plan, market, delay, book, cutoff, rate):
    row = {
        "id": plan["id"],
        "window": plan["window"],
        "leg": plan["leg"],
        "delay_ms": delay,
        "target_shares": plan["qty"] / 10**6,
        "shares": None,
        "model_net_usd": None,
        "settlement_net_usd": None,
        "reason": "missing_book",
    }
    if book is None:
        return row
    bids, asks, bb, ba, source, received = book
    if (
        max(bids, default=0) != bb
        or min(asks, default=10000) != ba
        or (bids and asks and bb >= ba)
    ):
        return dict(row, reason="inconsistent_book")
    if not (
        0 <= cutoff - source * 10**6 <= 250_000_000
        and 0 <= cutoff - received <= 250_000_000
    ):
        return dict(row, reason="stale_or_skewed")
    remaining = plan["qty"]
    expected, cost = 0, 0
    for price, qty in sorted(asks.items()):
        if price > plan["limit"] or not remaining:
            break
        # Integer picos per share, matching paper_mm::taker_cost_ppt.
        unit = price * 10**8 + rate * price * (10000 - price) // 100
        edge = plan["fair_ppt"] - unit
        if edge <= 0:
            continue
        take = min(remaining, qty)
        expected += take * edge
        cost += take * unit
        remaining -= take
    filled = plan["qty"] - remaining
    winner = market["winner"]
    realized = (
        (filled * SCALE * (winner == plan["leg"]) - cost) / 10**18 if winner else None
    )
    return dict(
        row,
        shares=filled / 10**6,
        model_net_usd=expected / 10**18,
        settlement_net_usd=realized,
        reason="ok",
    )


def replay(plans, markets, paths, delays, rate, anchor):
    def start(p):
        return p["receipt_ns"] if anchor == "receipt" else p["decision_ms"] * 10**6

    targets = sorted(
        (start(p) + delay * 10**6, p["id"], delay)
        for p in plans
        if start(p) is not None
        for delay in delays
    )
    if not targets:
        return []
    plans = {p["id"]: p for p in plans}
    token_by_id = {
        i: markets[str(p["window"])]["tokens"][p["leg"]] for i, p in plans.items()
    }
    tokens = set(token_by_id.values())
    # Match condition IDs to skip decoding unrelated markets' large raw messages.
    conditions = re.compile(
        b"|".join(re.escape(m["condition"].encode()) for m in markets.values())
    )
    books, results = {}, []
    pos = 0
    previous_seq = previous_ns = connection = None

    def snapshot():
        cutoff, oid, delay = targets[pos]
        p = plans[oid]
        results.append(
            measure(
                p,
                markets[str(p["window"])],
                delay,
                books.get(token_by_id[oid]),
                cutoff,
                rate,
            )
        )

    for path in sorted(paths):
        with gzip.open(path, "rb") as src:
            for line in src:
                header = HEADER.match(line)
                if header is None:
                    raise ValueError(f"invalid archive header in {path}")
                seq, ns = int(header[1]), int(header[2])
                kind = header[3]
                conn = header[4]
                if previous_ns is not None and ns < previous_ns:
                    raise ValueError(f"archive receive time regressed at {seq}")
                if previous_seq is not None and seq != previous_seq + 1:
                    books.clear()
                previous_ns, previous_seq = ns, seq
                while pos < len(targets) and targets[pos][0] < ns:
                    snapshot()
                    pos += 1
                if pos == len(targets):
                    return results
                if kind in (b"connection_error", b"connected", b"disconnected", b"gap"):
                    books.clear()
                if kind != b"message":
                    continue
                if conn is None:
                    raise ValueError(f"message without connection at {seq}")
                if conn != connection:
                    books.clear()
                    connection = conn
                if not conditions.search(line):
                    continue
                frame = json.loads(line)
                events = json.loads(frame["raw"])
                for event in events if isinstance(events, list) else [events]:
                    if isinstance(event, dict):
                        apply(books, event, tokens, ns)
    # No later frame proves coverage through the remaining query times.
    books.clear()
    while pos < len(targets):
        snapshot()
        pos += 1
    return results


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--plans", required=True, type=Path)
    ap.add_argument("--markets", required=True, type=Path)
    ap.add_argument("--csv", required=True, type=Path)
    ap.add_argument("--anchor", choices=("receipt", "decision"), default="receipt")
    ap.add_argument("--fee-ppm", required=True, type=int)
    ap.add_argument("--delays", type=int, nargs="+", default=[5, 25, 50, 100, 250])
    ap.add_argument("archives", nargs="+", type=Path)
    args = ap.parse_args()
    if (
        not 0 <= args.fee_ppm <= 1_000_000
        or min(args.delays) < 0
        or len(set(args.delays)) != len(args.delays)
    ):
        ap.error("invalid fee or delays")
    plans = json.loads(args.plans.read_text())
    markets = json.loads(args.markets.read_text())
    if not plans or len({p["id"] for p in plans}) != len(plans):
        ap.error("supply unique plan IDs from one Shadow run")
    markets = {str(p["window"]): markets[str(p["window"])] for p in plans}
    rows = replay(plans, markets, args.archives, args.delays, args.fee_ppm, args.anchor)
    if not rows:
        ap.error("no plans with selected timing anchor")
    with args.csv.open("w") as out:
        writer = csv.DictWriter(out, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    eligible = set.intersection(
        *(
            {r["id"] for r in rows if r["delay_ms"] == delay and r["reason"] == "ok"}
            for delay in args.delays
        )
    )
    for delay in args.delays:
        subset = [r for r in rows if r["delay_ms"] == delay and r["id"] in eligible]
        matched = [r for r in subset if r["shares"] > 0]
        print(
            json.dumps(
                {
                    "delay_ms": delay,
                    "common": len(subset),
                    "signals": len(plans),
                    "positive": len(matched),
                    "shares": round(sum(r["shares"] for r in subset), 6),
                    "model_net_usd": round(sum(r["model_net_usd"] for r in subset), 6),
                    "resolved": len(
                        [r for r in subset if r["settlement_net_usd"] is not None]
                    ),
                    "resolved_net_usd": round(
                        sum(r["settlement_net_usd"] or 0 for r in subset), 6
                    ),
                }
            )
        )


if __name__ == "__main__":
    main()
