#!/usr/bin/env python3
"""Compare verified paired audit observations with the pinned Python functions.

Uses each Rust pre-decision state, not an independently evolving Python account.
Never treats the Python taker stub's fill as an observed or simulated Rust fill.
"""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path

from strategy_oracle import model_reference, policy_reference, source

REASONS = dict(invalid_fv="InvalidFv", missing_book="MissingBook",
    price_or_edge_not_at_visible_bid="PriceOrEdge", missing_or_stale_depth="StaleDepth",
    risk_limit="RiskLimit", quoted="Quoted", cancel_pending="CancelPending",
    already_taken="AlreadyTaken", latency_wait="LatencyWait", missing_ask="MissingAsk",
    insufficient_edge="InsufficientEdge", submitted_pending="SubmittedPending",
    fok_price_depth_or_risk_failed="FokFailed", filled="FokProposed")


def policy_errors(c, d):
    expected = policy_reference(c)
    errors = []
    def check(ok, field):
        if not ok: errors.append(field)
    check(d["reason"] == REASONS[expected["reason"]], "reason")
    cancel = dict(id=c["request"]["old_maker"], ready_ms=c["context"]["now_ms"]+250) if expected["cancel"] else None
    check(d["cancel"] == cancel, "cancel")
    if c["request"]["kind"] == "maker":
        check(d["keep"] == expected["keep"], "keep")
        p, q = d["place"], expected["place"]
        check((p is None) == (q is None), "place")
        if p and q:
            for field, old, scale, tolerance in (("price_pips","price",1e4,0),
                    ("qty_micros","remaining",1e6,1.01),("queue_micros","queue",1e6,0),
                    ("ready_ms","ready",1e3,0),("expires_ms","expires",1e3,0)):
                value = q[old]*scale if tolerance else round(q[old]*scale)
                check(abs(p[field]-value) <= tolerance, field)
    else:
        check(d["consume_pending"] == expected["consume_pending"], "consume_pending")
        p, q = d["proposal"], expected["pending"]
        if q:
            check(p is not None and p["kind"] == "pending", "pending")
            if p and p["kind"] == "pending":
                check(p["limit_pips"] == round(q["price"]*1e4), "limit_pips")
                check(p["ready_ms"] == round(q["ready"]*1e3), "ready_ms")
                check(abs(p["unit_cost_ppt"]-q["unit_cost"]*1e12) <= 1.01, "unit_cost_ppt")
                check(abs(p["qty_micros"]-q["remaining"]*1e6) <= 1.01, "qty_micros")
        elif expected["fill"]:
            check(p is not None and p["kind"] == "fok_proposal", "fok_proposal")
            if p and p["kind"] == "fok_proposal":
                price, qty, _ = expected["fill"]
                check(p["ask_pips"] == round(price*1e4), "ask_pips")
                check(p["limit_pips"] == c["request"]["pending"]["limit_pips"], "limit_pips")
                check(abs(p["qty_micros"]-qty*1e6) <= 1.01, "qty_micros")
        else:
            check(p is None, "proposal")
    return errors, expected


def compare(path):
    assert path.stat().st_size <= 256*1024*1024, "audit file bound"
    counts, reasons, adapter = Counter(), Counter(), Counter()
    max_error = dict(probability_ppt=0, fair_value_ppt=0)
    failures, failure_count, seq, complete, digest = [], 0, 1, None, hashlib.sha256()
    def fail(kind, case, fields, expected, actual):
        nonlocal failure_count
        failure_count += 1
        if len(failures) < 20:
            failures.append(dict(kind=kind,id=case["id"],fields=fields,expected=expected,actual=actual))
    with path.open('rb') as stream:
        total = 0
        for index, raw in enumerate(iter(lambda: stream.readline(1_048_577), b'')):
            total += len(raw)
            assert total <= 256*1024*1024, "audit file grew past bound"
            assert len(raw) <= 1_048_576 and raw.endswith(b'\n'), "audit row bound/framing"
            assert complete is None, "content after completion"
            digest.update(raw)
            row = json.loads(raw)
            if index == 0:
                assert row == dict(kind="header",version=1,scope="paired-conditional-policy-audit",
                    independent_python_runtime=False,fill_calibrated=False), "audit header"
                continue
            kind = row["kind"]
            if kind == "complete":
                assert row["version"] == 1 and row["resimulated"] is True
                assert row["sequence"] == seq-1
                assert (row["models"],row["policies"]) == (counts["model"],counts["policy"])
                complete = row
                continue
            assert row["sequence"] == seq, "audit observation order"
            counts[kind] += 1
            if kind == "decisions":
                for step in row["decisions"]["steps"]:
                    adapter[step["reason"]] += 1
                seq += 1
            elif kind == "model":
                c, v = row["case"], row["valuation"]
                reasons["model:"+v["reason"]] += 1
                if c is None:
                    assert v["reason"] in ("paused","outside_quote_window","paired_book_coverage")
                    assert v["fair_value_ppt"] is None
                    continue
                expected = model_reference(c)
                counts["model_compared"] += 1
                if expected is None:
                    if v["fair_value_ppt"] is not None: fail(kind,c,["availability"],None,v)
                    continue
                if v["fair_value_ppt"] is None:
                    fail(kind,c,["availability"],expected,v)
                    continue
                counts["model_ready"] += 1
                shrink = c["shrink_ppt"]/1e12
                wanted = dict(probability_ppt=round(expected["p_up"]*1e12),
                    fair_value_ppt=round(((1-shrink)*expected["p_up"]+shrink*(c["bid_pips"]+c["ask_pips"])/20000)*1e12))
                errors = []
                for key, tolerance in (("probability_ppt",100_000),("fair_value_ppt",100_001)):
                    delta = abs(v[key]-wanted[key]);max_error[key] = max(max_error[key],delta)
                    if delta > tolerance: errors.append(key)
                if errors: fail(kind,c,errors,wanted,v)
            elif kind == "policy":
                c, d = row["case"], row["decision"]
                reasons[c["request"]["kind"]+":"+d["reason"]] += 1
                counts["policy_with_fair_value"] += c["context"]["fair_value_ppt"] is not None
                counts["policy_with_reservations"] += bool(c["portfolio"]["reservations"])
                counts["policy_with_inventory"] += any(p["up_micros"] or p["down_micros"] for p in c["portfolio"]["positions"])
                errors, expected = policy_errors(c,d)
                if errors: fail(kind,c,errors,expected,d)
            else:
                raise AssertionError("foreign audit record")
    assert complete is not None, "incomplete audit"
    return dict(version=1,scope="paired-conditional-policy-audit",passed=failure_count==0,
        conformance_status=('mismatch' if failure_count else
            'compared_ready_inputs' if counts['model_ready'] and counts['policy_with_fair_value'] else 'no_ready_model'),
        independent_python_runtime=False,fill_calibrated=False,fvm_qualified=False,
        counts=dict(counts),reasons=dict(sorted(reasons.items())),adapter_reasons=dict(sorted(adapter.items())),
        max_absolute_error=max_error,failure_count=failure_count,first_failures=failures,
        complete=complete,audit_sha256=digest.hexdigest(),
        source_manifest_sha256=hashlib.sha256((source/'provenance.json').read_bytes()).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('audit',type=Path)
    parser.add_argument('--output',type=Path,required=True)
    args = parser.parse_args()
    report = compare(args.audit)
    args.output.write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps(report))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
