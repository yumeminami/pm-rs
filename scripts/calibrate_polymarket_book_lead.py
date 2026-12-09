#!/usr/bin/env python3
"""Measure quote-depletion and trade notification order in raw CLOB archives."""
import argparse
from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from decimal import Decimal, InvalidOperation
import gzip
import json
from pathlib import Path


def number(value):
    try:
        result = Decimal(str(value))
        return result if result.is_finite() else None
    except (InvalidOperation, TypeError, ValueError):
        return None


def timestamp(event):
    try:
        return int(event["timestamp"])
    except (KeyError, ValueError, TypeError):
        return None


def records(paths):
    for path in paths:
        reader = gzip.open if path.suffix == ".gz" else open
        with reader(path, "rt", encoding="utf-8") as stream:
            for line in stream:
                yield json.loads(line)


def observations(rows, slug_prefix):
    tokens = {}
    books = {}
    drops = defaultdict(list)
    trades = defaultdict(list)
    epoch = 0
    last_sequence = None
    last_receipt = None
    counts = Counter()
    for row in rows:
        now = row["received_monotonic_ns"]
        seq = row["sequence"]
        kind = row["kind"]
        if (
            (last_sequence is not None and seq != last_sequence + 1)
            or (last_receipt is not None and now < last_receipt)
            or kind in {"connected", "disconnected", "connection_error"}
        ):
            books.clear()
            epoch += 1
        last_sequence, last_receipt = seq, now
        if kind == "market" and row["slug"].startswith(slug_prefix):
            for token in row["tokens"].values():
                tokens[token] = row["slug"]
        if kind != "message":
            continue
        try:
            body = json.loads(row["raw"])
        except ValueError:
            counts["non_json_messages"] += 1
            continue
        for event in body if isinstance(body, list) else [body]:
            if not isinstance(event, dict):
                continue
            event_type = event.get("event_type")
            asset = event.get("asset_id")
            source_ms = timestamp(event)
            if event_type == "book" and asset in tokens:
                book = {}
                for side, levels in (("BUY", "bids"), ("SELL", "asks")):
                    for level in event[levels]:
                        price, size = number(level["price"]), number(level["size"])
                        if price is not None and size is not None and size > 0:
                            book[side, price] = size
                books[asset] = (source_ms, book, {})
            elif event_type == "price_change":
                for change in event.get("price_changes", []):
                    asset = change.get("asset_id")
                    if asset not in books:
                        continue
                    price, size = number(change.get("price")), number(change.get("size"))
                    side = change.get("side")
                    if price is None or size is None or size < 0 or side not in {"BUY", "SELL"}:
                        continue
                    level = (side, price)
                    snapshot_ms, book, timestamps = books[asset]
                    watermark = timestamps.get(level, snapshot_ms)
                    if source_ms is not None and watermark is not None and source_ms < watermark:
                        counts["out_of_order_updates"] += 1
                        continue
                    previous = book.get(level, Decimal(0))
                    if size < previous:
                        drops[epoch, asset, side, price, previous - size].append((now, source_ms))
                        counts["depth_decreases"] += 1
                    if source_ms is not None:
                        timestamps[level] = source_ms
                    if size:
                        book[level] = size
                    else:
                        book.pop(level, None)
            elif event_type == "last_trade_price" and asset in tokens:
                counts["trade_messages"] += 1
                price, size = number(event.get("price")), number(event.get("size"))
                resting_side = {"BUY": "SELL", "SELL": "BUY"}.get(event.get("side"))
                if price is not None and size is not None and size > 0 and resting_side:
                    trades[epoch, asset, resting_side, price, size].append((now, source_ms))
    return drops, trades, counts


def unique_candidates(left, right, tolerance_ns):
    received = [obs[0] for obs in right]
    source_tolerance_ms = tolerance_ns // 1_000_000
    for now, source_ms in left:
        start = bisect_left(received, now - tolerance_ns)
        end = bisect_right(received, now + tolerance_ns)
        candidates = [
            index
            for index in range(start, end)
            if source_ms is None or right[index][1] is None
            or abs(source_ms - right[index][1]) <= source_tolerance_ms
        ]
        yield candidates[0] if len(candidates) == 1 else None


def distribution(values):
    if not values:
        return None
    ordered = sorted(values)

    def percentile(percent):
        # Nearest rank; return an observed delay instead of interpolating.
        index = (len(ordered) * percent + 99) // 100 - 1
        return ordered[index]

    return {f"p{p}": percentile(p) for p in (10, 50, 90, 95, 99)}


def measure(rows, slug_prefix, tolerance_ms, reference_book_lead_ns=None):
    drops, trades, counts = observations(rows, slug_prefix)
    offsets = []
    exchange_offsets = []
    tolerance_ns = tolerance_ms * 1_000_000
    for key, observed_trades in trades.items():
        if key not in drops:
            continue
        book = drops[key]
        trade_candidates = list(unique_candidates(observed_trades, book, tolerance_ns))
        book_candidates = list(unique_candidates(book, observed_trades, tolerance_ns))
        for trade_index, book_index in enumerate(trade_candidates):
            if book_index is None or book_candidates[book_index] != trade_index:
                continue
            trade_arrival, trade_source = observed_trades[trade_index]
            book_arrival, book_source = book[book_index]
            offsets.append(trade_arrival - book_arrival)
            if trade_source is not None and book_source is not None:
                exchange_offsets.append(trade_source - book_source)
    book_first = [offset for offset in offsets if offset > 0]
    lag = distribution(book_first)
    cutoff_coverage = None
    if reference_book_lead_ns is not None and book_first:
        within = sum(delay <= reference_book_lead_ns for delay in book_first)
        cutoff_coverage = {"within": within, "total": len(book_first)}
    return {
        "market_prefix": slug_prefix,
        "match_window_ms": tolerance_ms,
        "trade_messages": counts["trade_messages"],
        "depth_decreases": counts["depth_decreases"],
        "matches": len(offsets),
        "match_fraction": len(offsets) / counts["trade_messages"] if counts["trade_messages"] else None,
        "book_first": len(book_first),
        "trade_first": sum(offset < 0 for offset in offsets),
        "same_receipt_time": sum(offset == 0 for offset in offsets),
        "trade_minus_book_receipt_ns": distribution(offsets),
        "book_first_lag_ns": lag,
        "candidate_book_lead_ns": None if lag is None else lag["p95"],
        "reference_book_lead_ns": reference_book_lead_ns,
        "reference_coverage": cutoff_coverage,
        "trade_minus_book_exchange_ms": distribution(exchange_offsets),
        "non_json_messages": counts["non_json_messages"],
        "out_of_order_updates": counts["out_of_order_updates"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("segments", nargs="+", type=Path)
    parser.add_argument("--market-prefix", default="btc-updown-5m-")
    parser.add_argument("--match-window-ms", type=int, default=250)
    parser.add_argument("--reference-book-lead-ns", type=int,
                        help="Score a cutoff selected on an earlier archive")
    args = parser.parse_args()
    if args.reference_book_lead_ns is not None and not 0 <= args.reference_book_lead_ns <= args.match_window_ms * 1_000_000:
        parser.error("reference cutoff must be within the matching window")
    if args.match_window_ms <= 0:
        parser.error("match window must be positive")
    paths = sorted(set(args.segments))
    report = measure(records(paths), args.market_prefix,
                     args.match_window_ms, args.reference_book_lead_ns)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
