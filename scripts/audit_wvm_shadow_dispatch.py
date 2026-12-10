#!/usr/bin/env python3
"""Audit a run_wvm_shadow.py log, including orders withdrawn after Prepared."""
import argparse
from collections import Counter
import json
from math import ceil
from pathlib import Path
import re


def distribution(values):
    ordered = sorted(values)
    return {f"p{q}": ordered[ceil(len(ordered) * q / 100) - 1] if ordered else None
            for q in (50, 95, 99, 100)}


def placement_waits(plans, prepared):
    """Partition completed preparations by the logged source book age at publication."""
    groups = {name: [] for name in ("all", "source_age_0_to_250_ms",
                                    "source_age_over_250_ms", "unknown_source_age")}
    for order_id, record in prepared.items():
        plan = plans.get(order_id, {})
        try:
            published = int(plan["published_ms"])
            wait = int(record["place_started_ms"]) - published
        except (KeyError, ValueError):
            continue
        if wait < 0:
            continue
        try:
            age = published - int(plan["book_ms"])
        except (KeyError, ValueError):
            age = -1
        group = ("unknown_source_age" if age < 0 else
                 "source_age_0_to_250_ms" if age <= 250 else "source_age_over_250_ms")
        groups[group].append(wait)
        groups["all"].append(wait)
    return {name: {"count": len(samples), **distribution(samples)}
            for name, samples in groups.items()}


def preparation_stages(plans, prepared):
    """Join by order. WAL wait includes WAL I/O. Publication includes planning and plan WAL."""
    rows = []
    for order_id, result in prepared.items():
        plan = plans.get(order_id, {})
        values = {k: int(v) for k, v in (plan | result).items() if v.isdigit()}
        if 'decision_to_prepared_ms' not in values:
            continue
        for stage, end, start in [('decision_to_publish_us', 'published_ms', 'decision_ms'),
                                  ('publish_to_place_us', 'place_started_ms', 'published_ms')]:
            if end in values and start in values and values[end] >= values[start]:
                values[stage] = 1000 * (values[end] - values[start])
        rows.append(values)
    spans = ['decision_to_publish_us', 'planning_us', 'before_digest_us', 'snapshot_us', 'ingest_us', 'policy_us', 'validate_us',
             'after_digest_us', 'plan_wal_us', 'plan_recheck_us', 'audit_setup_us', 'audit_snapshot_us', 'audit_collect_us', 'plan_append_us',
             'plan_commit_us', 'publish_to_place_us', 'first_checks_us', 'signing_us', 'post_sign_to_wal_us',
             'post_sign_checks_us', 'final_gate_us', 'record_setup_us', 'wal_wait_us', 'wal_queue_us',
             'wal_io_us', 'wal_pickup_us', 'durable_apply_us']
    def summarize(selected):
        result = {}
        for stage in spans:
            samples = [r[stage] for r in selected if stage in r]
            if samples:
                result[stage] = dict(n=len(samples), **distribution(samples))
        return result
    cutoff = distribution([r['decision_to_prepared_ms'] for r in rows])['p95']
    tail = [r for r in rows if r['decision_to_prepared_ms'] >= cutoff]
    major = ['decision_to_publish_us', 'publish_to_place_us', 'first_checks_us', 'signing_us',
             'post_sign_to_wal_us', 'wal_wait_us']
    dominant = Counter(max(major, key=r.get) for r in tail if all(k in r for k in major))
    return dict(all=summarize(rows), slow_tail=summarize(tail), slow_cutoff_ms=cutoff,
                slow_count=len(tail), slow_largest_stage=dict(dominant))


def deadline_sweep(plans, writes, budgets, write_observable):
    """Fixed recorded plans. The cutoff is inclusive. A skipped plan cannot predict its replacement."""
    publication = {}
    for oid, plan in plans.items():
        times = [plan.get(k, "") for k in ("decision_ms", "published_ms")]
        if all(v.isdigit() for v in times):
            age = int(times[1]) - int(times[0])
            if age >= 0:
                publication[oid] = age
    send_ages = [int(w["decision_to_write_ms"]) for w in writes.values()
                 if w.get("decision_to_write_ms", "").isdigit()]
    rows = []
    for budget in budgets:
        expired = {oid for oid, age in publication.items() if age > budget}
        rows.append({
            "budget_ms": budget, "plans_observed": len(publication), "plans_expired": len(expired),
            "recorded_writes_with_expired_plan": len(expired.intersection(writes)) if write_observable else None,
            "writes_with_measured_age": len(send_ages) if write_observable else None,
            "writes_after_same_end_to_end_deadline": sum(age > budget for age in send_ages) if write_observable else None,
        })
    return rows


def audit(lines, expected_windows, minimum_prepared, p95_limit, decision_deadlines=()):
    windows = []
    events = {kind: {} for kind in ("PLAN", "PREPARED", "ORDER", "WITHHELD", "EXPIRED",
                                    "WRITE_ATTEMPT", "UNSENT")}
    duplicates = Counter()
    arrivals = []
    closing = None
    drained = False
    for line in lines:
        if line.startswith("{"):
            item = json.loads(line)
            if item.get("event") == "shadow_venue_post":
                arrivals.append(item["order_hash"])
            if (item.get("runtime") or {}).get("action") == "shutdown":
                closing = item
        drained |= "BTC5 DRAINED | CLOB confirms zero open orders" in line
        window = re.search(r"SHADOW WINDOW\s+(\d+)/(\d+)", line)
        if window:
            windows.append(tuple(map(int, window.groups())))
        event = re.search(r"SHADOW (PLAN|PREPARED|ORDER|WRITE_ATTEMPT|UNSENT)\s+#(\d+)", line)
        local = re.search(r"WVM LOCAL_WITHHELD id=(\d+) prepared=(true|false)", line)
        fields = dict(re.findall(r"(\w+)=([^\s|]+)", line))
        if event:
            kind, number = event.groups()
            if kind == "ORDER" and fields.get("source") != "POST":
                continue
        elif local:
            number, signed = local.groups()
            kind = "WITHHELD" if signed == "true" else "EXPIRED"
        else:
            continue
        order_id = int(number)
        if order_id in events[kind]:
            duplicates[kind] += 1
        events[kind][order_id] = fields

    planned, prepared, responses, withheld, expired = (
        set(events[k]) for k in ("PLAN", "PREPARED", "ORDER", "WITHHELD", "EXPIRED"))
    writes = events["WRITE_ATTEMPT"]
    versioned = bool(writes) or any("plan_sync_deferred" in plan for plan in events["PLAN"].values())
    stale = [row for row in events["UNSENT"].values() if row.get("reason") == "wvm_position_changed"]
    def elapsed(rows, field):
        return [int(row[field]) for row in rows if row.get(field, "").isdigit()]
    write_ms = elapsed(writes.values(), "decision_to_write_ms")
    receipt_ms = elapsed(writes.values(), "book_receipt_to_write_ms")
    stale_ms = elapsed(stale, "abandoned_age_ms")
    delays = distribution([int(e["decision_to_prepared_ms"]) for e in events["PREPARED"].values()])
    holds = sum(o["held"] for o in closing["orders"]) if closing else None
    checks = {
        "complete_windows": windows == [(n + 1, expected_windows) for n in range(expected_windows)],
        "sample_size": len(prepared) >= minimum_prepared,
        "latency": delays["p95"] is not None and delays["p95"] <= p95_limit,
        "identified_local_outcomes": (responses.isdisjoint(withheld) and
            prepared == responses | withheld and expired.isdisjoint(prepared) and
            (prepared | expired) <= planned and not duplicates),
        "mock_accepted": (len(responses) == len(arrivals) == len(set(arrivals))
            and all(arrivals)),
        "closing_account": bool(closing and drained and holds == 0 and
            closing["ledger_available_cash_micros"] == closing["cash_micros"] and
            not closing["alarm"] and not closing["financial_pending"] and
            not any(o["needs_reconcile"] for o in closing["orders"])),
    }
    if versioned:
        checks["write_attempts_match_mock_posts"] = set(writes) == responses and len(writes) == len(arrivals)
    per_window = {}
    for order_id, plan in events["PLAN"].items():
        opening = int(plan["decision_ms"]) // 300_000 * 300
        window = per_window.setdefault(opening, Counter())
        window["plans"] += 1
        window["prepared"] += order_id in prepared
        window["post_responses"] += order_id in responses
        window["withheld_after_prepared"] += order_id in withheld
        window["expired_before_prepared"] += order_id in expired
        if plan.get("taker") == "true":
            window["taker_plans"] += 1
            window["taker_post_responses"] += order_id in responses
    return {
        "local_write_timing": {
            "available": versioned, "write_attempts": len(writes) if versioned else None,
            "decision_to_write_ms": dict(n=len(write_ms), **distribution(write_ms)),
            "book_receipt_to_write_ms": dict(n=len(receipt_ms), **distribution(receipt_ms)),
            "decision_to_write_at_most_5ms": sum(t <= 5 for t in write_ms) if versioned else None,
            "position_invalidations": len(stale) if versioned else None,
            "invalidated_age_ms": dict(n=len(stale_ms), **distribution(stale_ms)),
        },
        "decision_deadline_sweep": deadline_sweep(events["PLAN"], writes, decision_deadlines, versioned),
        "per_window_by_start_epoch": per_window,
        "windows_started": [n for n, _ in windows], "plans": len(planned),
        "expired_before_prepared": len(expired), "prepared": len(prepared),
        "withheld_after_prepared": len(withheld), "post_responses": len(responses),
        "mock_acceptances": len(arrivals), "duplicates": dict(duplicates),
        "prepared_without_outcome": sorted(prepared - responses - withheld),
        "preparation_stages_us": preparation_stages(events["PLAN"], events["PREPARED"]),
        "published_to_place_ms": placement_waits(events["PLAN"], events["PREPARED"]),
        "decision_to_prepared_ms": delays, "closing_hold_micros": holds,
        "checks": checks, "passed": all(checks.values()),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--windows", type=int, default=8)
    parser.add_argument("--minimum-prepared", type=int, default=100)
    parser.add_argument("--p95-ms", type=int, default=50)
    parser.add_argument("--decision-deadlines-ms", type=int, nargs="+", default=[],
                        help="score each publication deadline against the same recorded plans")
    args = parser.parse_args()
    if any(b <= 0 for b in args.decision_deadlines_ms):
        parser.error("decision deadlines must be positive")
    with args.log.open() as source:
        result = audit(source, args.windows, args.minimum_prepared, args.p95_ms, args.decision_deadlines_ms)
    print(json.dumps(result, indent=2))
    raise SystemExit(0 if result["passed"] else 1)
