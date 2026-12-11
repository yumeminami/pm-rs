"""Offline analysis of the existing FVM BTC5/ETH5 capture exports."""

import argparse
from bisect import bisect_right
from collections import defaultdict
import csv
from datetime import datetime, timezone
from decimal import Decimal
from hashlib import file_digest
from itertools import groupby
import json
from math import isfinite
from pathlib import Path
from statistics import mean, median


HORIZONS = (1, 5, 10, 30, 60)
TRAIN_END = int(datetime(2026, 11, 30, tzinfo=timezone.utc).timestamp())
MAX_BOOK_AGE = 6


def quote_at(series, target, earliest_source=float("-inf")):
    """Return the latest quote received by target, if its source is also fresh."""
    i = bisect_right(series, (target, float("inf"), float("inf"))) - 1
    if i < 0:
        return None
    receive, source, midpoint = series[i]
    if earliest_source <= source <= receive and target - source <= MAX_BOOK_AGE:
        return midpoint
    return None


def phase(quantity, outcomes):
    if len(outcomes) > 1:
        return "both_sides_same_second"
    side = next(iter(outcomes))
    other = "Down" if side == "Up" else "Up"
    if quantity[side] == quantity[other] == 0:
        return "first"
    if quantity[side] == quantity[other]:
        return "reopen_from_balanced"
    return "add_heavier" if quantity[side] > quantity[other] else "buy_lighter"


def attribute(quantity, cost, winner):
    """Value paired shares at $1 and residual shares at the observed settlement."""
    pair = min(quantity.values())
    pair_cost = sum(pair * cost[s] / quantity[s] for s in quantity if quantity[s])
    gross = quantity[winner] - sum(cost.values())
    paired = pair - pair_cost
    return paired, gross - paired, gross


def summarize(rows):
    result = {"fills": len(rows), "windows": len({r["slug"] for r in rows})}
    keys = ("age", "spot_bps", "settlement", *HORIZONS, *(f"{tau}_postfill" for tau in HORIZONS))
    for key in keys:
        values = [r[key] for r in rows if r[key] is not None]
        result[str(key)] = {
            "n": len(values), "coverage": len(values) / len(rows) if rows else 0,
            "mean": mean(values) if values else None,
            "median": median(values) if values else None,
        }
    return result


def summarize_inventory(positions):
    output = {}
    for asset in ("BTC", "ETH"):
        rows = [row for row in positions if row["asset"] == asset]
        if not rows:
            continue
        delays = [r["first_opposite_delay"] for r in rows if r["first_opposite_delay"] is not None]
        output[asset] = {
            "windows": len(rows),
            "first_second_median": median(r["first_second"] for r in rows),
            "first_opposite_delay_samples": len(delays),
            "first_opposite_delay_median": median(delays) if delays else None,
            "two_sided_windows": sum(
                Decimal(r["observed_up"]) > 0 and Decimal(r["observed_down"]) > 0 for r in rows
            ),
            **{name: sum(r[name] for r in rows) for name in ("gross_paired", "gross_directional", "gross")},
        }
    return output


def conditional_side(cases):
    """Train empirical buy-side probabilities and score on later whole windows."""
    train = defaultdict(list)
    test = []
    for case in cases:
        if case["start"] < TRAIN_END:
            train[case["asset"], None].append(case["up"])
            train[case["asset"], case["state"]].append(case["up"])
            book, _, inventory = case["state"]
            train[case["asset"], (book, inventory)].append(case["up"])
        else:
            test.append(case)
    output = {}
    for asset in ("BTC", "ETH"):
        held = [r for r in test if r["asset"] == asset]
        asset_train = train[asset, None]
        result = {"train_batches": len(asset_train), "test_batches": len(held),
                  "test_windows": len({r["start"] for r in held})}
        if asset_train and held:
            prior = (sum(asset_train) + 1) / (len(asset_train) + 2)
            errors = defaultdict(lambda: defaultdict(list))
            for row in held:
                group = train.get((asset, row["state"]), [])
                book, _, inventory = row["state"]
                without_spot = train.get((asset, (book, inventory)), [])
                # Shrink sparsely observed states to the same asset's train prior.
                estimate = (sum(group) + 10 * prior) / (len(group) + 10)
                book_inventory = (sum(without_spot) + 10 * prior) / (len(without_spot) + 10)
                for name, forecast in (
                    ("training_prior", prior), ("up_midpoint", row["up_mid"]),
                    ("book_inventory", book_inventory), ("conditional", estimate)
                ):
                    errors[name][row["start"]].append((forecast - row["up"]) ** 2)
            result["brier_equal_window"] = {
                name: mean(mean(values) for values in by_window.values())
                for name, by_window in errors.items()
            }
        output[asset] = result
    return output


def analyze(fills, books):
    quotes = defaultdict(list)
    up_quotes = {}
    for row in books:
        bid, ask = row["bid_p0"], row["ask_p0"]
        if bid is None or ask is None or not 0 <= bid <= ask <= 1:
            continue
        if any(value is None or not isfinite(value)
               for value in (row["received_at"], row["book_timestamp_ms"])):
            continue
        series = quotes[row["token_id"]]
        series.append((row["received_at"], row["book_timestamp_ms"] / 1000, (bid + ask) / 2))
        if row["outcome"] == "Up":
            up_quotes[row["slug"]] = series
    for series in quotes.values():
        series.sort()

    markouts = defaultdict(list)
    fill_stamps = defaultdict(list)
    positions = []
    cases = []
    for slug, group in groupby(sorted(fills, key=lambda r: (r["slug"], r["timestamp"])), key=lambda r: r["slug"]):
        window = list(group)
        sample = window[0]
        asset, start, winner = sample["asset"], sample["t0"], sample["result"]
        if winner not in ("Up", "Down") or any(
            r["side"] != "BUY" or r["result"] != winner or r["outcome_src"] != "gamma"
            or r["outcome"] not in ("Up", "Down") or not 0 <= r["price"] <= 1
            or not (isfinite(r["size"]) and r["size"] > 0) or not start <= r["timestamp"] < start + 300
            for r in window
        ):
            raise ValueError(f"{slug}: expected within-window BUY fills with one Gamma outcome")
        quantity = {"Up": Decimal(0), "Down": Decimal(0)}
        cost = quantity.copy()
        first_batch = first_opposite = None
        opening_side = None
        for second, batch in groupby(window, key=lambda r: int(r["timestamp"])):
            batch = list(batch)
            outcomes = {r["outcome"] for r in batch}
            label = phase(quantity, outcomes)
            if first_batch is None:
                first_batch = second
                if label == "first":
                    opening_side = next(iter(outcomes))
            if opening_side is not None and first_opposite is None and outcomes - {opening_side}:
                first_opposite = second - first_batch
            up_mid = quote_at(up_quotes.get(slug, ()), second - 0.001)
            spot, anchor = batch[0]["S"], batch[0]["K0"]
            has_spot = all(value is not None and isfinite(value) and value > 0 for value in (spot, anchor))
            spot_bps = 1e4 * (spot / anchor - 1) if has_spot else None
            if len(outcomes) == 1 and up_mid is not None and spot_bps is not None:
                inventory = float(quantity["Up"] - quantity["Down"])
                cases.append({
                    "asset": asset, "start": start, "up": int("Up" in outcomes), "up_mid": up_mid,
                    "state": (int(up_mid >= 0.5), int(spot_bps >= 0), (inventory > 0) - (inventory < 0)),
                })
            for row in batch:
                side = row["outcome"]
                price = row["price"]
                size = Decimal(str(row["size"]))
                series = quotes.get(row["token_id"], ())
                item = {"slug": slug, "age": second - start, "spot_bps": spot_bps,
                        "settlement": 100 * (int(winner == side) - price)}
                for tau in HORIZONS:
                    target = second + tau
                    midpoint = quote_at(series, target) if target < start + 300 else None
                    item[tau] = 100 * (midpoint - price) if midpoint is not None else None
                    # At second resolution, source >= second + 1 guarantees the quote
                    # is after any fill in the batch. Polling rarely resolves tau=1.
                    postfill = quote_at(series, target, second + 1) if target < start + 300 else None
                    item[f"{tau}_postfill"] = 100 * (postfill - price) if postfill is not None else None
                markouts[asset, label].append(item)
                markouts[asset, "all"].append(item)
                fill_stamps[asset].append(second)
                quantity[side] += size
                cost[side] += size * Decimal(str(price))
        paired, directional, gross = attribute(quantity, cost, winner)
        positions.append({
            "slug": slug, "asset": asset, "first_second": first_batch - start,
            "first_opposite_delay": first_opposite, "opening_side": opening_side,
            "observed_up": str(quantity["Up"]), "observed_down": str(quantity["Down"]),
            "net_up_minus_down": str(quantity["Up"] - quantity["Down"]),
            "gross_paired": float(paired), "gross_directional": float(directional), "gross": float(gross),
        })
    return {
        "markout_cents": {f"{asset}/{label}": summarize(rows)
                          for (asset, label), rows in sorted(markouts.items())},
        "observed_inventory_by_window": positions,
        "observed_inventory_summary": summarize_inventory(positions),
        "conditional_side": conditional_side(cases),
        "fill_span_by_asset": {
            asset: [min(stamps), max(stamps)]
            for asset, stamps in sorted(fill_stamps.items())
        },
    }


def archived_cashflows(trades_path, windows_path, rebates_path):
    """Compare fills against matching cashflow aggregates without allocating wallet rebates."""
    def read_rows(path):
        with path.open(newline="") as source:
            return list(csv.DictReader(source))

    trades = read_rows(trades_path)
    market_rows = {r["condition_id"]: r for r in read_rows(windows_path)}
    rebates = defaultdict(Decimal)
    for row in read_rows(rebates_path):
        rebates[row["type"]] += Decimal(row["usdc_size"])
    sums = defaultdict(Decimal)
    eligible_rows = eligible_windows = 0
    for condition, group in groupby(sorted(trades, key=lambda r: r["condition_id"]), key=lambda r: r["condition_id"]):
        rows = list(group)
        market = market_rows[condition]
        if len(rows) != int(market["n_trades"]):
            continue
        eligible_rows += len(rows)
        eligible_windows += 1
        cash = defaultdict(Decimal)
        for row in rows:
            cash[row["side"]] += Decimal(row["usdc"])
        redeem = Decimal(market["redeem_usdc"])
        sums["buy"] += cash["BUY"]
        sums["sell"] += cash["SELL"]
        sums["redeem"] += redeem
        sums["aggregate_redeem_based"] += Decimal(market["pnl_redeem_based"])
        sums["aggregate_theory_based"] += Decimal(market["pnl_theory"])
    sums["reconstructed_redeem_based"] = sums["sell"] + sums["redeem"] - sums["buy"]
    return {"fills": eligible_rows, "markets": eligible_windows,
            "source_fills": len(trades), "source_markets": len(market_rows),
            "source_fill_span": [min(int(r["timestamp"]) for r in trades),
                                 max(int(r["timestamp"]) for r in trades)],
            "cashflow": {key: str(value) for key, value in sums.items()},
            "wallet_rebates_unallocated": {key: str(value) for key, value in rebates.items()}}


def main():
    import pyarrow.parquet as parquet

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fvm_rep", type=Path)
    args = parser.parse_args()
    root = args.fvm_rep
    fills = root / "out/fvm_fills_scored.parquet"
    books = root / "out/books_scored.parquet"
    archives = [root / f"data/nov19/{name}_FVM.csv" for name in ("trades", "per_window", "rebates")]
    sources = {}
    for path in [fills, books, *archives]:
        with path.open("rb") as source:
            sources[str(path.relative_to(root))] = file_digest(source, "sha256").hexdigest()
    result = analyze(parquet.ParquetFile(fills).read().to_pylist(),
                     parquet.ParquetFile(books).read().to_pylist())
    result["sources_sha256"] = sources
    result["archived_cashflows"] = archived_cashflows(*archives)
    result["train_end_exclusive_utc"] = datetime.fromtimestamp(TRAIN_END, timezone.utc).isoformat()
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
