import gzip
import json
import tempfile
import unittest
from pathlib import Path

from replay_wvm_taker_latency import replay


class TakerLatencyTest(unittest.TestCase):
    def test_depth_at_cutoff_partial_fills_and_reconnect(self):
        markets = {
            "0": {
                "tokens": {"Up": "u", "Down": "d"},
                "condition": "condition-1",
                "winner": "Down",
            }
        }
        plans = [
            {
                "id": 1,
                "window": 0,
                "decision_ms": 1000,
                "receipt_ns": 1000000000,
                "leg": "Up",
                "limit": 5100,
                "qty": 7000000,
                "fair_ppt": 530000000000,
            }
        ]
        frames = []

        def add(ms, kind, message=None):
            row = {
                "sequence": len(frames) + 1,
                "received_ns": ms * 1000000,
                "received_monotonic_ns": ms * 1000000,
                "kind": kind,
                "connection": 1,
            }
            if message:
                row["raw"] = json.dumps(
                    dict(market="condition-1", timestamp=str(ms), **message)
                )
            frames.append(row)

        add(
            1000,
            "message",
            {
                "event_type": "book",
                "asset_id": "u",
                "bids": [{"price": "0.49", "size": "1"}],
                "asks": [
                    {"price": "0.5", "size": "2"},
                    {"price": "0.51", "size": "2"},
                    {"price": "0.52", "size": "8"},
                ],
            },
        )
        add(
            1020,
            "message",
            {
                "event_type": "price_change",
                "price_changes": [
                    {
                        "asset_id": "u",
                        "side": "SELL",
                        "price": "0.5",
                        "size": "0",
                        "best_bid": "0.49",
                        "best_ask": "0.51",
                    }
                ],
            },
        )
        add(1040, "disconnected")
        add(1100, "connected")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "fixture.gz"
            with gzip.open(path, "wt") as f:
                for frame in frames:
                    f.write(json.dumps(frame, separators=(",", ":")) + "\n")
            rows = replay(plans, markets, [path], [5, 20, 50, 200], 50000, "receipt")
        self.assertEqual([r["shares"] for r in rows], [4, 2, None, None])
        self.assertAlmostEqual(rows[0]["model_net_usd"], 0.05001)
        self.assertAlmostEqual(rows[0]["settlement_net_usd"], -2.06999)


if __name__ == "__main__":
    unittest.main()
