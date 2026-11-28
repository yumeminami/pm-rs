#!/usr/bin/env python3
"""Independent, fixed metadata decisions; no Rust, clock or network access."""
import copy
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
digest = lambda b: list(hashlib.sha256(b).digest())
word = lambda n: list(n.to_bytes(32, "big"))
encoded = lambda v: json.dumps(v, separators=(",", ":")).encode()
policy = dict(version=1, path="/markets/{id}", body_limit=131072,
              connect_seconds=2, call_seconds=3, window_seconds=300,
              families=["btc", "eth"], clock_age_seconds=30, send_lead_seconds=5,
              gtd_lead_seconds=125, expiration_buffer_seconds=60)
binding = dict(version=1, origin="http://127.0.0.1:8", market_id="7", outcome="Up",
               instrument=word(1234), policy_sha256=digest(json.dumps(
                   policy, sort_keys=True, separators=(",", ":")).encode()))
state = dict(binding=binding, generation=0, clock_generation=0, pending=False,
             last=None, anchor=None, closed_seen=False, fault="Pending",
             parse_lenient_count=0, point=None, last_order=None)
point = dict(wall_ns=1000030000000, elapsed_ns=0)
rows, bodies = [], {}


def add(event):
    rows.append(dict(market=event, decision=copy.deepcopy(state)))


add(dict(event="Bind", binding=binding))
body = dict(id="7", slug="btc-updown-5m-900", conditionId="0x" + "42" * 32,
            version="v1", outcomes=["Down", "Up"], outcomePrices='["0.3","0.7"]',
            clobTokenIds=["5678", "1234"], positionIds=["5678", "1234"],
            orderPriceMinTickSize=0.001, orderMinSize=5, negRisk=False,
            endDate="1970-01-01T00:20:00Z", closedTime=None,
            active=True, closed=False, acceptingOrders=True, enableOrderBook=True)
data = dict(id="7", slug=body["slug"], condition=[66] * 32, route="Ctf",
            labels=["Down", "Up"], instruments=[word(5678), word(1234)],
            prices_micros=[300000, 700000], selected=1, tick_pips=10,
            minimum_micros=5000000, start_ns=900000000000, end_ns=1200000000000,
            closed_at_ns=None, active=True, accepting=True, order_book=True, closed=False)
anchor = dict(condition=[66] * 32, route="Ctf", start_ns=900000000000,
              end_ns=1200000000000, other=word(5678))


def round_(generation, raw_body, normalized, fault, closed_seen=False):
    state.update(generation=generation, clock_generation=1, pending=True,
                 last=None, point=None, last_order=None, fault="Pending")
    add(dict(event="Begin", generation=generation, clock_generation=1))
    raw = encoded(raw_body)
    bodies[hashlib.sha256(raw).hexdigest()] = raw.decode()
    obs = dict(status=200, length=len(raw), sha256=digest(raw), data=normalized, fault=None)
    state.update(pending=False, last=obs, point=point, fault=fault,
                 anchor=anchor, closed_seen=closed_seen)
    add(dict(event="Round", generation=generation, observation=obs, point=point))


round_(1, body, data, None)
order = dict(id=2, token="1234", side="BUY", price="0.431", size="5", order_type="GTD",
             expiration=1260, salt=2, timestamp_ms=1700000000000, cash_fee_cap=0, share_fee_cap=0)
for reason, price in [(None, "0.431"), ("Tick", "0.4311")]:
    order["price"] = price
    state["last_order"] = dict(id=2, input_sha256=digest(encoded(order)),
                                allowed=reason is None, reason=reason)
    add(dict(event="Check", generation=1, clock_generation=1, point=point, order=copy.deepcopy(order)))
reversed_body = dict(body, outcomes=["Up", "Down"], outcomePrices=["0.7", "0.3"], clobTokenIds='["1234","5678"]')
reversed_data = dict(data, labels=["Up", "Down"], prices_micros=[700000, 300000],
                     instruments=[word(1234), word(5678)], selected=0)
round_(2, reversed_body, reversed_data, None)
round_(3, dict(body, version="v2"), dict(data, route="PositionManager"), "Unsupported")
round_(4, dict(body, closed=True, closedTime="1970-01-01 00:17:00+00"),
       dict(data, closed=True, closed_at_ns=1020000000000), "Closed", True)
round_(5, body, data, "Closed", True)
clock = json.loads((ROOT / "fixtures/clock_v1.json").read_text())["records"][:3]
fixture = dict(schema=1, provenance="Synthetic independently calculated metadata, mappings, policy and hashes; historical explicit clock points.",
               clock_records=clock, records=rows, bodies=bodies)
(ROOT / "fixtures/market_v1.json").write_text(json.dumps(fixture, indent=2) + "\n")
print(f"generated {len(rows)} metadata event/decision fixtures and {len(bodies)} raw objects")
evidence = ROOT / "docs/evidence/markets"
provenance = json.loads((evidence / "market-provenance.json").read_text())
for name, output in [("recent-closed-market", "market_ctf_5m.json"), ("closed-market", "market_position_5m.json")]:
    raw = (evidence / f"{name}.json").read_bytes()
    source = next(row for row in provenance if row["name"] == name)
    assert hashlib.sha256(raw).hexdigest() == source["sha256"] and len(raw) == source["length"]
    (ROOT / "fixtures" / output).write_text(json.dumps(json.loads(raw)[0], indent=2) + "\n")
print("extracted two public market objects from hash-verified archived responses")
