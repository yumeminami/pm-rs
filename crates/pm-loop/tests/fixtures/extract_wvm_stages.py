"""What: Extract approximate per-order stages and independent nearest-rank references.
Why: Replay historical durations against a deterministic reference.
Inputs/outputs: Two original journal files produce a CSV and a golden table.
Invariants: Deterministic, integers only, no network; writes only the two output files.
Failure: Raises on duplicate non-reply events, negative durations or missing input files.
Rejected: Treating these derived intervals as a true T1-T4 measurement.
"""
import argparse
import csv
import re
from pathlib import Path

EVENT = re.compile(r"\bBTC5\s+(PREPARED|WRITE_ATTEMPT|ORDER|REJECT)\s+#(\d+)\b")
FIELD = re.compile(r"\b([a-z_]+)=(-?\d+)\b")
SERIES = "compute sign commit send tick_to_ack t3_minus_t1 t4_minus_t3".split()


def read_orders(path):
    orders = {}
    duplicates = 0
    for line in path.read_text().splitlines():
        event = EVENT.search(line)
        if not event:
            continue
        kind = event[1]
        fields = {key: int(value) for key, value in FIELD.findall(line)}
        if kind in ("ORDER", "REJECT"):
            if not re.search(r"\bsource=POST\b", line) or "request_us" not in fields:
                continue
            kind = "reply"
        parts = orders.setdefault(int(event[2]), {})
        if kind == "reply" and kind in parts:
            duplicates += 1
            continue
        if kind in parts:
            raise ValueError(f"duplicate {kind} for order {event[2]}")
        parts[kind] = fields
    return orders, duplicates


def extract(source, output):
    rows, skipped, backlog = [], 0, 0
    duplicate_replies = 0
    columns = {name: [] for name in SERIES}
    for unit in ("ten", "one"):
        orders, duplicates = read_orders(source / f"{unit}.short-iso-precise.txt")
        duplicate_replies += duplicates
        for order, parts in sorted(orders.items()):
            if not {"PREPARED", "WRITE_ATTEMPT", "reply"} <= parts.keys():
                skipped += 1
                continue
            prep, write = parts["PREPARED"], parts["WRITE_ATTEMPT"]
            compute = (write["book_receipt_to_write_ms"] - write["decision_to_write_ms"]) * 1_000_000
            sign = prep["signing_us"] * 1000
            commit = prep["wal_wait_us"] * 1000
            send = parts["reply"]["request_us"] * 1000
            if min(compute, sign, commit, send) < 0:
                raise ValueError(f"negative duration for {unit} order {order}")
            behind = int(prep["wal_queue_us"] >= 1000)
            backlog += behind
            t3 = compute + sign
            t3c = t3 + commit
            rows.append((unit, order, 0, compute, t3, t3c, t3c + send, behind))
            durations = (compute, sign, commit, send, sum((compute, sign, commit, send)),
                         compute + sign, commit + send)
            for name, value in zip(SERIES, durations):
                columns[name].append(value)

    output.mkdir(parents=True, exist_ok=True)
    with (output / "wvm_live_1210_stages.csv").open("w", newline="") as stream:
        writer = csv.writer(stream, lineterminator="\n")
        writer.writerow("unit,order,t1_ns,t2_ns,t3_ns,t3c_ns,t4_ns,behind_backlog".split(","))
        writer.writerows(rows)
    lines = [f"rows {len(rows)} behind_backlog {backlog} skipped {skipped} duplicate_replies {duplicate_replies}"]
    for name, samples in columns.items():
        if samples:
            values = sorted(samples)
            n = len(values)
            ranks = [values[(p*n + 99)//100 - 1] for p in (50, 95, 99)]
            lines.append(" ".join(map(str, (name, n, *ranks, values[-1]))))
    table = "\n".join(lines) + "\n"
    (output / "wvm_live_1210_stages.golden").write_text(table)
    print(table, end="")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path, nargs="?", default=Path(__file__).resolve().parent)
    args = parser.parse_args()
    extract(args.source, args.output)
