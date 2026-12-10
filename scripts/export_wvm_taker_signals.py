#!/usr/bin/env python3
"""Export decision-time prices for every logged buy Taker plan from a closed Shadow journal."""

import argparse
import json
import mmap
import re
from pathlib import Path

PREFIX = re.compile(
    rb'engine_json=\{(?:"automation_version":1|"wvm_plan_version":2),"event":\{"sequence":(\d+),'
)


def last_receipt(frame):
    if frame["kind"] == "wvm_pair_depth":
        return max(leg["received_ns"] for leg in frame["depth"]["legs"])
    if frame["kind"] == "binance_btc":
        return frame["received_ms"] * 10**6
    return None


def export(log, journal):
    wanted = {}
    for line in log.open():
        match = re.search(r"SHADOW PLAN #(\d+) .*?\| (Up|Down) \| taker=true", line)
        if match:
            fields = dict(re.findall(r"(\w+)=([^\s|]+)", line))
            wanted.setdefault(int(fields["strategy_seq"]), []).append(
                (int(match[1]), match[2], fields)
            )
    signals = {}
    for path in sorted(journal.glob("seg-*.pmj")):
        with (
            path.open("rb") as source,
            mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as buf,
        ):
            for match in PREFIX.finditer(buf):
                plans = wanted.get(int(match[1]))
                if not plans:
                    continue
                # PMJ1 has a 44-byte header. Read this frame's exact payload,
                # including legacy hashes when present. JSON may contain delimiters.
                header = match.start() - 44
                if header < 0 or buf[header : header + 4] != b"PMJ1":
                    continue
                size = int.from_bytes(buf[header + 4 : header + 8], "little")
                end = match.start() + size
                if size > 1 << 20 or end > len(buf):
                    raise ValueError(f"incomplete automation record in {path}")
                record = json.loads(buf[match.start() + len(b"engine_json=") : end])
                decisions = record["decisions"]
                frames = record["event"]["input"].get("frames", [])
                times = [last_receipt(frame) for frame in frames]
                receipt = max(times) if times and None not in times else None
                values = {
                    v["market"]: v["fair_value_ppt"] for v in decisions["valuations"]
                }
                specs = {
                    op["spec"]["id"]: op["spec"]
                    for step in decisions["steps"]
                    if step["taker"]
                    for op in step["operations"]
                    if op["op"] == "place"
                }
                for oid, leg, fields in plans:
                    s = specs[oid]
                    if (
                        oid in signals
                        or s["ready_ms"] != int(fields["decision_ms"])
                        or s["price_pips"] != int(fields["price_pips"])
                        or s["qty_micros"] != int(fields["quantity_micros"])
                        or s["market"] != int(fields["market"])
                        or s["leg"].lower() != leg.lower()
                    ):
                        raise ValueError(f"plan/journal mismatch for {oid}")
                    fair = values[s["market"]]
                    signals[oid] = {
                        "id": oid,
                        "window": s["ready_ms"] // 300000 * 300,
                        "decision_ms": s["ready_ms"],
                        "receipt_ns": receipt,
                        "leg": leg,
                        "limit": s["price_pips"],
                        "qty": s["qty_micros"],
                        "fair_ppt": fair if leg == "Up" else 10**12 - fair,
                    }
    if len(signals) != sum(map(len, wanted.values())):
        raise ValueError("missing or duplicate plan in journal/log")
    return sorted(signals.values(), key=lambda p: p["id"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("journal", type=Path)
    args = parser.parse_args()
    print(json.dumps(export(args.log, args.journal)))
