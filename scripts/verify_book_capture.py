#!/usr/bin/env python3
"""Independent Decimal/dict fold of the captured public order-book messages."""
import hashlib
import json
from decimal import Decimal
from pathlib import Path

root = Path(__file__).resolve().parents[1]
path = root / "docs/evidence/market-stream/public_frames.json"
fixture = json.loads(path.read_text())
asset = str(int.from_bytes(bytes(fixture["binding"]["instrument"]), "big"))
condition = "0x" + bytes(fixture["binding"]["condition"]).hex()
bids, asks, timestamp, frames = {}, {}, None, 0


def number(value, scale):
    exact = Decimal(value) * scale
    assert exact == exact.to_integral_value(), (value, scale)
    return int(exact)


def selected(message):
    if message["asset_id"] != asset:
        return False
    assert message["market"].lower() == condition
    return True


def levels(values):
    result = {number(v["price"], 10000): number(v["size"], 1000000) for v in values}
    assert len(result) == len(values)
    assert all(0 < p < 10000 and q > 0 for p, q in result.items())
    return result


def best(side, bid):
    if not side:
        return None
    p = max(side) if bid else min(side)
    return dict(price_pips=p, size_micros=side[p])


for row in fixture["events"]:
    event = row["input"]
    if event["type"] in ("connected", "gap"):
        bids, asks, timestamp = {}, {}, None
    else:
        assert event["type"] == "frame"
        frames += 1
        messages = json.loads(event["text"])
        if isinstance(messages, dict):
            messages = [messages]
        for message in messages:
            kind = message["event_type"]
            if kind == "book" and selected(message):
                bids, asks = levels(message["bids"]), levels(message["asks"])
                updated = int(message["timestamp"])
            elif kind == "price_change":
                changes = [c for c in message["price_changes"] if c["asset_id"] == asset]
                if not changes:
                    continue
                assert message["market"].lower() == condition and timestamp is not None
                for change in changes:
                    assert change["side"] in ("BUY", "SELL")
                    side = bids if change["side"] == "BUY" else asks
                    p, q = number(change["price"], 10000), number(change["size"], 1000000)
                    assert 0 < p < 10000 and q >= 0
                    if q:
                        side[p] = q
                    else:
                        side.pop(p, None)
                updated = int(message["timestamp"])
            else:
                raise AssertionError(("capture has an unreviewed event shape", kind))
            assert updated > 0 and (timestamp is None or updated >= timestamp)
            timestamp = updated
            assert not bids or not asks or max(bids) < min(asks)
    canonical = [timestamp, sorted(bids.items()), sorted(asks.items())]
    digest = list(hashlib.sha256(json.dumps(canonical, separators=(",", ":")).encode()).digest())
    expected = dict(bids=len(bids), asks=len(asks), best_bid=best(bids, True),
                    best_ask=best(asks, False), book_timestamp_ms=timestamp, book_sha256=digest)
    for key, value in expected.items():
        assert row["decision"][key] == value, (frames, key, value, row["decision"][key])
assert frames > 1
print(json.dumps(dict(public_frames=frames, independent_decimal_fold=True,
                      every_book_digest_matches=True, live=False), indent=2))
