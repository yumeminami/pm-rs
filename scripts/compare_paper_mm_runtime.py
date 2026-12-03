#!/usr/bin/env python3
"""Replay frozen BTC5 and ETH5 frames through deployed Python and Rust Paper."""

import argparse
from collections import Counter
import importlib
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from types import ModuleType, SimpleNamespace
from zoneinfo import ZoneInfo

from compare_paper_signals import load_functions

MICRO = 1_000_000
PPT = 1_000_000_000_000
OUTCOMES = ("Up", "Down")


def load_oracle(repo, root_module):
    # A separate invocation per profile loads precisely one deployed source tree.
    sys.path.insert(0, str(repo))
    paper = ModuleType("paper")
    paper.__path__ = [str(repo / "paper")]
    sys.modules["paper"] = paper
    observability = ModuleType("observability")
    observability.__path__ = []
    event_log = ModuleType("observability.strategy_event_log")
    event_log.BEIJING = ZoneInfo("Asia/Shanghai")
    telemetry = ModuleType("telemetry")
    telemetry.count = lambda *args, **kwargs: None
    sys.modules.update({"observability": observability, event_log.__name__: event_log,
                        "telemetry": telemetry})
    signal = importlib.import_module("paper.signal_paper")
    account = importlib.import_module("paper.paper_account")
    calibrated = importlib.import_module("paper.paper_calibration")
    policy = load_functions(root_module, ("refresh_fv",),
                            dict(sim=signal.sim, SYMBOL={"BTC5": "BTC5", "ETH5": "ETH5"}))
    return signal, account, calibrated, policy


def legacy_book(book):
    if book is None:
        return None
    return dict(bid=None if book["bid_pips"] is None else book["bid_pips"] / 10_000,
                ask=None if book["ask_pips"] is None else book["ask_pips"] / 10_000,
                ts=book["bbo_at_ms"] / 1000,
                depth_ts=(book["depth_at_ms"] or 0) / 1000)


def restore_opening(db, prefix, opening):
    rows = {}
    for position in opening.get("positions", []):
        market = position["market"]
        start, asset = market["start_s"], market["series"]
        rows[start, asset] = position
        for side in OUTCOMES:
            name = side.lower()
            holding = position[name]
            if holding["shares_micros"] or holding["cost_micros"]:
                db.execute(f"""INSERT INTO {prefix}_fills(window_start,asset,token,side,size,cost,fee)
                            VALUES(?,?,?,?,?,?,0)""",
                           (start, asset, market[f"{name}_token"], side,
                            holding["shares_micros"] / MICRO, holding["cost_micros"] / MICRO))
    realized = opening.get("realized_micros", 0) / MICRO
    if realized:
        db.execute(f"INSERT INTO {prefix}_trades(pnl) VALUES(?)", (realized,))
    rebates = opening.get("rebates")
    if rebates:
        for role in ("maker", "taker"):
            history = rebates[role]
            for day, values in history["days"].items():
                db.execute("INSERT INTO paper_rebate_days VALUES(?,?,?,?)",
                           (int(day), role, values["weighted_micros"], values["earned_micros"]))
            db.execute("INSERT INTO paper_rebate_credits VALUES(?,?,?,?)",
                       (rebates["day"], role, history["credited_micros"], 0))
    return rows


def python_replay(args, settings, frames, opening):
    signal, account, calibrated, policy = load_oracle(args.python_repo, args.root_module)
    clock = SimpleNamespace(now=frames[0]["at_ms"] / 1000)
    timer = SimpleNamespace(time=lambda: clock.now)
    models = {}

    def read_model(_feed, series, *_args):
        model = models[series]
        return None if model is None else {"p_up": model / PPT}

    for module in (signal, signal.sim, calibrated):
        module.time = timer
    rules, risk = settings["rules"], settings["risk"]
    policy.update(time=timer, cl_model=read_model, dual_mm=SimpleNamespace(cl_model=read_model),
                  SHRINK=rules["shrink_ppt"] / PPT, FV_REFRESH=rules["fair_refresh_ms"] / 1000)
    samples = [row for line in args.maker_samples.read_text().splitlines()
               if (row := json.loads(line))["known"] and row["duration"] is not None]
    calibrated.samples = lambda: [(r["filled"] / r["size"], r["duration"], r["refused"]) for r in samples]
    prefix = "mm" if args.profile == "dual_mm" else "wvm"
    db = sqlite3.connect(":memory:")
    db.executescript(f"""
        CREATE TABLE {prefix}_fills(id INTEGER PRIMARY KEY, ts, window_start, asset, token,
                                    side, role, price, size, fee, cost);
        CREATE TABLE {prefix}_trades(id INTEGER PRIMARY KEY, window_start, asset, pnl);
    """)
    account.initialize(db, signal.POLICY, {}, clock.now)
    seeded = restore_opening(db, prefix, opening)
    books, active, submissions = {}, {}, []
    feed = SimpleNamespace(book=books.get)
    execution = calibrated.PaperExecution(SimpleNamespace(con=db, cfg={}, name=args.profile), feed)
    seed_order = opening.get("calibration_sequence", 0)
    if seed_order:
        db.execute("INSERT INTO paper_order_lifecycle(id,submitted,due,status) VALUES(?,0,0,'restart_cancelled')",
                   (seed_order,))
    submit, record_buy = execution.submit, signal.record_buy

    def observe_maker(**order):
        submit(**order)
        submissions.append((round(clock.now * 1000), order["asset"], order["outcome"], "maker",
                            round(order["price"] * 10_000), round(order["size"] * MICRO)))

    def observe_fill(st, con, prefix, side, price, size, role, rate, now, reason):
        if role == "taker":
            submissions.append((round(now * 1000), st.series["id"], side, role,
                                round(price * 10_000), round(size * MICRO)))
        record_buy(st, con, prefix, side, price, size, role, rate, now, reason)

    execution.submit, signal.record_buy = observe_maker, observe_fill
    for frame in frames:
        clock.now = frame["at_ms"] / 1000
        market_map = {row["market"]["series"]: row for row in frame["markets"]}
        books.clear()
        for series, row in market_map.items():
            for side in OUTCOMES:
                token = row["market"][f"{side.lower()}_token"]
                books[token] = legacy_book(row[side.lower()])
            models[series] = row["model_ppt"]
        execution.poll(clock.now)
        if frame.get("poll_only") or execution.pending:
            continue
        with db:
            account.rollover(db, clock.now)
        for series in ("BTC5", "ETH5"):
            row = market_map.get(series)
            if row is None:
                active.pop(series, None)
                continue
            market = row["market"]
            st = active.get(series)
            if st is None or st.start != market["start_s"]:
                tokens = {side: market[f"{side.lower()}_token"] for side in OUTCOMES}
                description = "Chainlink twap-60s" if row["supports_twap60"] else ""
                st = active[series] = SimpleNamespace(
                    start=market["start_s"],
                    market=dict(tokens=tokens, description=description, min_order_size=row["minimum"] / MICRO,
                                tick=row["tick"] / 10_000),
                    series=dict(id=series, duration=300, fee=settings[f"{series[:3].lower()}_fee_rate_ppm"] / MICRO),
                    shares=dict.fromkeys(OUTCOMES, 0), cost=dict.fromkeys(OUTCOMES, 0),
                    fees=0, fv=None, fv_ts=0, orders={}, retiring=[], pending_take={}, taken=set())
                position = seeded.get((st.start, series))
                if position:
                    for side in OUTCOMES:
                        name = side.lower()
                        st.shares[side] = position[name]["shares_micros"] / MICRO
                        st.cost[side] = position[name]["cost_micros"] / MICRO
                        if position.get(f"took_{name}"):
                            st.taken.add(tokens[side])
            st.portfolio = list(active.values())
            if args.profile == "wvm" and not 30 <= clock.now - st.start <= 270:
                st.orders.clear()
                st.pending_take.clear()
                continue
            refresh = policy["refresh_fv"]
            refresh(*((None, st, feed, None) if args.profile == "dual_mm" else (st, feed, None)))
            clip = rules["base_qty_micros"] / MICRO
            max_net = risk["window_net_micros"] / MICRO
            max_cost = risk["window_cost_micros"] / MICRO
            signal.quote(st, feed, db, prefix, clock.now, rules["delta_ppt"] / PPT, clip,
                         max_net, max_cost, rules["min_maker_edge_ppt"] / PPT, execution=execution)
            if args.profile == "wvm":
                signal.taker(st, feed, db, clock.now, clip, max_net, max_cost,
                             rules["min_taker_edge_ppt"] / PPT, execution=execution)
    lifecycle = list(db.execute("SELECT finished, status, filled FROM paper_order_lifecycle WHERE id>? ORDER BY id",
                                (seed_order,)))
    fills = list(db.execute("SELECT ts, asset, outcome, role, price, size, fee_micros "
                            "FROM paper_execution ORDER BY rowid"))
    spent = db.execute(f"SELECT COALESCE(SUM(cost+COALESCE(fee,0)),0) FROM {prefix}_fills").fetchone()[0]
    cash = (settings["risk"]["initial_cash_micros"] + opening.get("realized_micros", 0)
            + round(account.credited(db) * MICRO) - round(spent * MICRO))
    db.close()
    return submissions, [(None if mark is None else round(mark * 1000), status, round(qty * MICRO))
                         for mark, status, qty in lifecycle], [
        (round(mark * 1000), series, side, role, round(price * 10_000), round(qty * MICRO), fee)
        for mark, series, side, role, price, qty, fee in fills], cash


def rust_replay(args, settings, frames, opening):
    tokens = {row["market"][f"{side.lower()}_token"]: (row["market"]["series"], side)
              for frame in frames for row in frame["markets"] for side in OUTCOMES}
    with tempfile.TemporaryDirectory(prefix="paper-mm-runtime-") as location:
        root = Path(location)
        journal, receipts = root / "journal", root / "receipts.jsonl"
        journal.mkdir()
        opening_path, config = root / "opening.json", root / "settings.json"
        opening_path.write_text(json.dumps(opening))
        config.write_text(json.dumps(settings))
        subprocess.run([args.binary, "paper-calibrated-init", journal, opening_path], check=True,
                       stdout=subprocess.DEVNULL)
        subprocess.run([args.binary, "paper-calibrated-mm-replay", journal, config, args.tape],
                       check=True, stdout=subprocess.DEVNULL)
        subprocess.run([args.binary, "paper-calibrated-export", journal, receipts], check=True,
                       stdout=subprocess.DEVNULL)
        rows = [json.loads(row) for row in receipts.read_text().splitlines()]
    submissions, maker_ids, terminal, fills = {}, [], {}, []
    statuses = dict(ZeroFill="zero_fill", AwayFromBid="away_from_bid", Refused="refused",
                    Expired="expired")
    for tx in rows[1:-1]:
        for event, result in zip(tx["events"], tx["results"], strict=True):
            if event["kind"] != "execution":
                continue
            point = event["point"]
            order = point["input"]
            order_id = point["id"]
            if order["kind"] == "order":
                series, side = tokens[order["token"]]
                submissions[order_id] = (point["at_ms"], series, side, order["role"],
                                         order["price_pips"], order["size_micros"])
                if order["role"] == "maker":
                    maker_ids.append(order_id)
            status = statuses.get(result["status"], result["status"])
            quantity = result.get("filled_micros", 0)
            if status not in ("pending", "already_terminal"):
                terminal[order_id] = (point["at_ms"], status, quantity)
            if quantity:
                _, series, side, role, _, _ = submissions[order_id]
                fills.append((point["at_ms"], series, side, role, result["price_pips"],
                              quantity, result["fee_micros"]))
    return (list(submissions.values()), [terminal.get(key, (None, "pending", 0)) for key in maker_ids],
            fills, rows[-1]["state"]["cash_micros"])


def compare(left, right, qty_index=None):
    for index, (a, b) in enumerate(zip(left, right)):
        if qty_index is not None and a[:qty_index] == b[:qty_index] and a[qty_index + 1:] == b[qty_index + 1:]:
            if abs(a[qty_index] - b[qty_index]) <= 1:
                continue
        if a != b:
            return dict(index=index, python=a, rust=b)
    if len(left) != len(right):
        index = min(len(left), len(right))
        return dict(index=index, python=left[index:index + 1], rust=right[index:index + 1])
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=("dual_mm", "wvm"), required=True)
    for name in ("python-repo", "root-module", "binary", "settings", "maker-samples", "tape"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--opening", type=Path, help="Previously exported Paper account without pending orders")
    args = parser.parse_args()
    settings = json.loads(args.settings.read_text())
    settings.update(maker_samples=str(args.maker_samples.resolve()))
    frames = json.loads(args.tape.read_text())["cases"]
    initial = (json.loads(args.opening.read_text()) if args.opening else
               dict(version=1, profile=args.profile, cash_micros=settings["risk"]["initial_cash_micros"],
                    calibration_sequence=0))
    if initial["profile"] != args.profile:
        parser.error("opening must belong to the selected profile")
    py = python_replay(args, settings, frames, initial)
    rs = rust_replay(args, settings, frames, initial)
    clipped = [abs(a[5] - b[5]) for a, b in zip(py[0], rs[0]) if a[:5] == b[:5] and a[5] != b[5]]
    discrepancies = [compare(py[0], rs[0]), compare(py[1], rs[1], 2), compare(py[2], rs[2], 5)]
    difference = rs[3] - py[3]
    report = dict(profile=args.profile, frames=len(frames),
                  windows=sorted({row["market"]["start_s"] for frame in frames for row in frame["markets"]}),
                  submissions=dict(python=Counter(r[3] for r in py[0]), rust=Counter(r[3] for r in rs[0])),
                  maker_outcomes=dict(python=Counter(r[1] for r in py[1]), rust=Counter(r[1] for r in rs[1])),
                  fills=dict(python=len(py[2]), rust=len(rs[2])), cash_difference_micros=difference,
                  same_price_quantity_differences=len(clipped),
                  max_same_price_quantity_delta_micros=max(clipped, default=0),
                  first_discrepancy=dict(zip(("submission", "maker_terminal", "fill"), discrepancies, strict=True)))
    print(json.dumps(report, indent=2))
    return int(any(discrepancies) or abs(difference) > len(py[2]))


if __name__ == "__main__":
    raise SystemExit(main())
