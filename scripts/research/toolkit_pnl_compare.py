"""Run the pinned Toolkit Python PnL function against captured public responses."""

import argparse
from collections import defaultdict
from dataclasses import asdict
from decimal import Decimal
import importlib.util
import json
from pathlib import Path
import sys

import httpx


WALLET = "0xd84403efd50b49a1d8a7181627e00307e6ea5908"


def load_toolkit(root):
    script = root / "skills/polymarket-pnl/compute_precise_pnl.py"
    spec = importlib.util.spec_from_file_location("toolkit_precise_pnl", script)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    module.REQUEST_DELAY = 0
    return module


def replay(toolkit, activities, positions=()):
    """Isolate a specified sample and simulate cursor pages to test accounting."""
    def handle(request):
        assert request.method == "GET"
        params = request.url.params
        if request.url.path == "/v2/activity":
            rows = [row for name in params["type"].split(",") for row in activities.get(name, [])]
        elif request.url.path == "/v2/positions":
            rows = positions
        elif request.url.path == "/v2/activity/combos":
            rows = []
        else:
            raise AssertionError(f"unexpected request {request.url.path}")
        offset = int(params.get("cursor", 0))
        # Small pages deliberately exercise the upstream cursor path.
        next_offset = offset + 7
        cursor = str(next_offset) if next_offset < len(rows) else None
        return httpx.Response(200, json={"data": rows[offset:next_offset],
                                         "pagination": {"has_more": cursor is not None,
                                                        "next_cursor": cursor}})

    with httpx.Client(transport=httpx.MockTransport(handle)) as client:
        return toolkit.compute_address_pnl(client, WALLET)


def cash_rows(trades, lifecycle):
    activities = defaultdict(list)
    for row in trades:
        activities["TRADE"].append(row)
    for name, contents in lifecycle.items():
        activities[name].extend(contents["rows"])
    return activities


def chain_windows(gamma, receipts, decode_receipt):
    tokens = {
        token: (int(start), market["conditionId"], outcome)
        for start, market in gamma.items()
        for token, outcome in zip(json.loads(market["clobTokenIds"]), json.loads(market["outcomes"]), strict=True)
    }
    by_window = defaultdict(dict)
    for receipt in receipts:
        if receipt["status"] != "0x1":
            raise ValueError("expected a successful receipt")
        for start, key, trade in decode_receipt(receipt, tokens):
            if start <= trade["timestamp"] < start + 300:
                if key in by_window[start]:
                    raise ValueError(f"repeated chain event {key}")
                by_window[start][key] = trade
    return by_window


def settled_from_chain(market, chain, activity):
    prices = list(map(Decimal, json.loads(market["outcomePrices"])))
    if not market["closed"] or sorted(prices) != [0, 1]:
        raise ValueError("expected final binary settlement")
    winner = json.loads(market["outcomes"])[prices.index(1)]
    quantity = defaultdict(Decimal)
    fees = Decimal(0)
    gross = Decimal(0)
    for row in chain.values():
        if row["side"] != "BUY":
            raise ValueError("receipt sample expects buys only")
        size = Decimal(str(row["size"]))
        quantity[row["transaction_hash"], row["token_id"], row["side"]] += size
        gross += size * (int(row["outcome"] == winner) - Decimal(str(row["price"])))
        fees += Decimal(str(row["fee"]))
    expected = defaultdict(Decimal)
    for row in activity:
        expected[row["transaction_hash"], row["token_id"], row["side"]] += Decimal(str(row["size"]))
    if quantity.keys() != expected.keys() or any(abs(quantity[k] - expected[k]) > Decimal("0.00001") for k in quantity):
        raise ValueError("Activity and receipts disagree on fill quantities")
    return {"events": len(chain), "groups": len(quantity), "fees": float(fees), "net": float(gross - fees)}


def compare(toolkit, snapshot, gamma, legacy, chain):
    activities = cash_rows(snapshot["activity"]["rows"], snapshot["lifecycle"])
    windows = []
    for start, market in sorted(gamma.items()):
        condition = market["conditionId"]
        subset = {name: [r for r in rows if r["condition_id"] == condition]
                  for name, rows in activities.items()}
        result = replay(toolkit, subset)
        chain_result = settled_from_chain(market, chain[int(start)], subset["TRADE"])
        rows = {name: len(rows) for name, rows in subset.items()}
        windows.append({
            "start": int(start), "source_rows": rows, "pnl": result.pnl,
            "buy": result.total_buy, "sell": result.total_sell, "redeem": result.total_redeem,
            "merge": result.total_merge, "split": result.total_split,
            "legacy_chain_fee_gamma_pnl": legacy[start]["pnl_less_chain_fees"],
            "chain": chain_result, "difference": result.pnl - chain_result["net"],
        })

    # Synthetic lifecycle checks complement the observed windows without each event.
    sample = {"TRADE": [{"type": "TRADE", "side": "BUY", "usdc_size": 2.25},
                        {"type": "TRADE", "side": "SELL", "usdc_size": 1.5}],
              "SPLIT": [{"type": "SPLIT", "usdc_size": 3}],
              "MERGE": [{"type": "MERGE", "usdc_size": 1}],
              "REDEEM": [{"type": "REDEEM", "usdc_size": 4}],
              "MAKER_REBATE": [{"type": "MAKER_REBATE", "usdc_size": 0.5}],
              "TAKER_REBATE": [{"type": "TAKER_REBATE", "usdc_size": 0.125}]}
    synthetic = replay(toolkit, sample, [{"current_size": 2, "current_price": 0.25}])
    assert synthetic.pnl == 2.25 and not synthetic.complete
    assert "unsupported_activity:TAKER_REBATE" in synthetic.data_incomplete_reasons
    return {
        "windows": windows,
        "matched_windows": len(windows),
        "absolute_error_matched": sum(abs(row["difference"]) for row in windows),
        "net_matched": sum(row["pnl"] for row in windows),
        "synthetic": {k: v for k, v in asdict(synthetic).items() if k not in ("computed_at", "address")},
        "synthetic_with_taker_rebate": str(Decimal(str(synthetic.pnl)) + Decimal("0.125")),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("toolkit", type=Path)
    parser.add_argument("receipt_dir", type=Path)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("chain_tools", type=Path, help="directory with the existing receipt decoder")
    args = parser.parse_args()
    gamma = json.loads((args.receipt_dir / "gamma.json").read_text())
    legacy = json.loads((args.receipt_dir / "fees/fee-reconciliation.json").read_text())
    receipts = json.loads((args.receipt_dir / "fees/receipts.json").read_text())
    snapshot = json.loads(args.snapshot.read_text())
    sys.path.insert(0, str(args.chain_tools))
    from fvm_public_fee_reconciliation import decode_receipt

    chain = chain_windows(gamma, receipts, decode_receipt)
    print(json.dumps(compare(load_toolkit(args.toolkit), snapshot, gamma, legacy, chain), indent=2))


if __name__ == "__main__":
    main()
