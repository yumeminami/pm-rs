from decimal import Decimal
import unittest

from fvm_fill_audit import TRAIN_END, analyze, attribute, conditional_side, phase, quote_at


class FillAuditTests(unittest.TestCase):
    def test_phase_uses_pre_batch_balances(self):
        self.assertEqual(phase({"Up": 0, "Down": 0}, {"Up"}), "first")
        self.assertEqual(phase({"Up": 3, "Down": 0}, {"Up", "Down"}), "both_sides_same_second")
        self.assertEqual(phase({"Up": 3, "Down": 0}, {"Up"}), "add_heavier")
        self.assertEqual(phase({"Up": 3, "Down": 0}, {"Down"}), "buy_lighter")
        self.assertEqual(phase({"Up": 3, "Down": 3}, {"Down"}), "reopen_from_balanced")

    def test_quote_uses_both_clocks_and_rejects_future_duplicate(self):
        series = [(9.5, 9, 0.2), (10.5, 10.75, 0.3), (11, 10.9, 0.4)]
        self.assertEqual(quote_at(series, 10), 0.2)
        self.assertIsNone(quote_at(series, 10.5))
        self.assertEqual(quote_at(series, 11), 0.4)
        self.assertIsNone(quote_at(series, 11, 11))
        self.assertIsNone(quote_at(series, 17))

    def test_pair_and_directional_cash_add_up(self):
        qty = {"Up": Decimal(4), "Down": Decimal(2)}
        cost = {"Up": Decimal("2.4"), "Down": Decimal(1)}
        self.assertEqual(attribute(qty, cost, "Up"), (Decimal("-0.2"), Decimal("0.8"), Decimal("0.6")))

    def test_held_out_windows_do_not_train_asset_prior(self):
        base = {"asset": "BTC", "state": (1, 1, 1), "up_mid": 0.8}
        train = [{**base, "start": TRAIN_END - 300, "up": 1}]
        held = [{**base, "start": TRAIN_END, "up": 0}] * 20
        result = conditional_side(train + held)
        self.assertEqual(result["BTC"]["train_batches"], 1)
        self.assertEqual(result["BTC"]["test_windows"], 1)
        self.assertAlmostEqual(result["BTC"]["brier_equal_window"]["training_prior"], (2 / 3) ** 2)
        self.assertNotIn("brier_equal_window", result["ETH"])

    def test_same_second_fills_preserve_multiplicity_and_stop_at_market_end(self):
        base = {"slug": "b", "asset": "BTC", "t0": 0, "result": "Down", "side": "BUY",
                "outcome_src": "gamma", "price": 0.4, "size": 3, "K0": None, "S": None}
        up = {**base, "outcome": "Up", "token_id": "1", "timestamp": 20}
        down = {**base, "outcome": "Down", "token_id": "2", "timestamp": 20}
        late = {**down, "timestamp": 299}
        books = [{"token_id": "2", "slug": "b", "outcome": "Down", "received_at": 300,
                  "book_timestamp_ms": 300000, "bid_p0": 0.9, "ask_p0": 1.0}]
        result = analyze([up, up, down, late], books)
        position = result["observed_inventory_by_window"][0]
        self.assertIsNone(position["opening_side"])
        self.assertEqual((position["observed_up"], position["observed_down"]), ("6", "6"))
        self.assertEqual(result["markout_cents"]["BTC/both_sides_same_second"]["fills"], 3)
        self.assertEqual(result["markout_cents"]["BTC/all"]["1"]["n"], 0)


if __name__ == "__main__":
    unittest.main()
