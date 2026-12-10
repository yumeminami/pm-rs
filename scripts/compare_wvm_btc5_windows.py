#!/usr/bin/env python3
"""Compare a verified private WVM journal copy to the Rust Paper dashboard projection."""
import argparse
import json
from pathlib import Path
import sqlite3
import struct

MICROS = 1_000_000


def journal_records(journal):
    for segment in sorted(journal.glob("seg-*.pmj")):
        with segment.open("rb") as source:
            while header := source.read(44):
                if len(header) != 44:
                    raise ValueError(f"incomplete header in {segment.name}")
                length = struct.unpack_from("<I", header, 4)[0]
                kind = struct.unpack_from("<H", header, 20)[0]
                if kind not in (1, 4, 7, 13):
                    source.seek(length, 1)
                    continue
                payload = source.read(length)
                if len(payload) != length:
                    raise ValueError(f"incomplete record in {segment.name}")
                if payload.startswith(b"engine_json="):
                    yield kind, json.loads(payload[12:])


def live_orders(journal):
    plans, orders, posted, totals = {}, {}, set(), {}
    for kind, record in journal_records(journal):
        if kind == 13:
            for step in record.get("decisions", {}).get("steps", []):
                for operation in step["operations"]:
                    if operation["op"] == "place":
                        spec = operation["spec"]
                        plans[spec["id"]] = (spec["ready_ms"] // 300_000 * 300, spec["leg"])
        elif kind == 1:
            orders[record["id"]] = record
        elif kind == 4 and record["method"] == "POST":
            posted.add(record["id"])
        elif kind == 7 and "counters" in record:
            totals[record["input"]["id"]] = record["counters"]
    if posted.difference(orders) or totals.keys() - orders.keys() or orders.keys() - plans.keys():
        raise ValueError("incomplete live order-to-window mapping")
    return plans, orders, posted, totals


def compare(journal, paper, start, count):
    plans, orders, posted, totals = live_orders(journal)
    with sqlite3.connect(paper.resolve().as_uri() + "?mode=ro", uri=True) as db:
        db.row_factory = sqlite3.Row
        db.execute("BEGIN")
        rows = []
        for window in range(start, start + count * 300, 300):
            key = ("BTC5", window)
            paper_orders = db.execute(
                "select count(*) submitted, count(case when filled>0 then 1 end) filled, "
                "count(case when filled>0 and lower(role)='maker' then 1 end) filled_maker, "
                "count(case when filled>0 and lower(role)='taker' then 1 end) filled_taker "
                "from paper_order_lifecycle where asset=? and window_start=?", key
            ).fetchone()
            settlements = db.execute(
                "select winner,pnl,up_shares,down_shares,up_cost,down_cost,fees from wvm_trades "
                "where asset=? and window_start=?", key
            ).fetchall()
            if len(settlements) > 1:
                raise ValueError(f"duplicate paper settlement for {window}")
            paper_result = dict(settlements[0]) if settlements else {}
            ids = [i for i in orders if plans[i][0] == window]
            paper_tokens = {}
            for leg, token in db.execute(
                "select distinct lower(outcome), token from paper_order_lifecycle "
                "where asset=? and window_start=?", key
            ):
                if leg in paper_tokens and paper_tokens[leg] != token:
                    raise ValueError(f"multiple Paper token IDs for {window} {leg}")
                paper_tokens[leg] = token
            checked = 0
            for i in ids:
                leg = plans[i][1]
                if leg in paper_tokens:
                    if paper_tokens[leg] != orders[i]["token"]:
                        raise ValueError(f"different Paper/live token for {window} {leg}")
                    checked += 1
            filled = [i for i in ids if totals.get(i, {}).get("net", 0) > 0]
            shares = {leg: sum(totals[i]["net"] for i in filled if plans[i][1] == leg)
                      for leg in ("up", "down")}
            cost = sum(totals[i]["gross_cash"] + totals[i]["cash_fees"] for i in ids if i in totals)
            fee = sum(totals[i]["cash_fees"] for i in ids if i in totals)
            winner = paper_result.get("winner", "").lower()
            pnl = (shares[winner] - cost) / MICROS if winner in shares else None
            if not cost and not any(shares.values()):
                pnl = 0.0
            rows.append({
                "start_s": window, "outcome_from_paper_settlement": winner or None,
                "local_intents_with_matching_paper_token": checked,
                "paper": {**dict(paper_orders), **paper_result},
                "live": {"local_intents": len(ids), "post_orders": len(posted.intersection(ids)), "filled": len(filled),
                         "filled_maker": sum(orders[i]["post_only"] for i in filled),
                         "filled_taker": sum(not orders[i]["post_only"] for i in filled),
                         "up_shares": shares["up"] / MICROS, "down_shares": shares["down"] / MICROS,
                         "cost_including_cash_fees": cost / MICROS, "cash_fees": fee / MICROS,
                         "settlement_pnl_before_rebates": pnl},
            })
        return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("journal", type=Path)
    parser.add_argument("paper_db", type=Path)
    parser.add_argument("start_s", type=int)
    parser.add_argument("--windows", type=int, default=8)
    args = parser.parse_args()
    if args.start_s % 300 or args.windows < 1:
        parser.error("start must be aligned to a BTC5 window and windows must be positive")
    print(json.dumps(compare(args.journal, args.paper_db, args.start_s, args.windows), indent=2))
