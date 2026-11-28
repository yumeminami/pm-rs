#!/usr/bin/env python3
"""Dual maker-first paper bot with trade-print fill simulation.

Quotes post-only bids on both sides, fills them only when a SELL print
crosses the bid, and settles at expiry. No real orders, no private key.
"""

import json
import logging
import math
import os
import sqlite3
import statistics
import time

import httpx

import exec_log
import paper_bot as pb
import mm_simulation as sim
from chainlink_feed import ChainlinkFeed
from mm_feed import MMFeed

DB_PATH = os.environ.get("PAPER_DB", "/opt/polybot/paper_mm.db")
SHRINK = float(os.environ.get("SHRINK", "0.75"))
DELTA = float(os.environ.get("DELTA", "0.01"))
BASE_SHARES = int(os.environ.get("BASE_SHARES", "5"))
MAX_NET = int(os.environ.get("MAX_NET", "20"))
MAX_COST = float(os.environ.get("MAX_COST", "100"))
FV_REFRESH = float(os.environ.get("FV_REFRESH", "5"))
POLL_SECONDS = 2

SERIES = [s for s in pb.SERIES if s["id"] in ("BTC5", "ETH5")]
SYMBOL = {"BTC5": "btc/usd", "ETH5": "eth/usd"}

log = logging.getLogger("dualmm")
logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
logging.getLogger("httpx").setLevel(logging.WARNING)


def db():
    con = sqlite3.connect(DB_PATH, timeout=15)
    con.execute("PRAGMA journal_mode=WAL")
    con.execute("""CREATE TABLE IF NOT EXISTS mm_fills (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        ts INTEGER, window_start INTEGER, asset TEXT, token TEXT,
        side TEXT, price REAL, size REAL, cost REAL
    )""")
    con.execute("""CREATE TABLE IF NOT EXISTS mm_trades (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        window_start INTEGER NOT NULL, asset TEXT NOT NULL,
        up_shares REAL, down_shares REAL, up_cost REAL, down_cost REAL,
        winner TEXT, pnl REAL, settled_at INTEGER,
        UNIQUE(window_start, asset)
    )""")
    con.commit()
    return con


class WinState:
    def __init__(self, series, market, start):
        self.series = series
        self.market = market
        self.start = start
        self.orders = {}
        self.retiring = []
        self.shares = {"Up": 0.0, "Down": 0.0}
        self.cost = {"Up": 0.0, "Down": 0.0}
        self.fv = None
        self.fv_ts = 0


def cl_model(feed, sym, start, duration, now, diagnostics=None):
    ref = feed.reference_checked(sym, start)
    spot = feed.spot(sym)
    sig = feed.sigma_timed(sym)
    if diagnostics is not None:
        diagnostics.update(reference=ref, spot=spot, sigma=sig)
    if ref is None or spot is None or sig is None or sig <= 0:
        return None
    r = max(0, duration - (now - start))
    if r >= 60:
        expected = spot
        var_factor = max(0.1, r - 39.5)
    else:
        locked = feed.locked_integral(sym, (start + duration - 60) * 1000, now * 1000)
        if locked is None:
            return None
        expected = (locked + spot * r) / 60.0
        var_factor = max(0.01, (r / 60.0) ** 2 * (r / 3.0))
    sd = sig * spot * math.sqrt(var_factor)
    if sd <= 0:
        return None
    return {"p_up": pb.cdf((expected - ref) / sd), "ref": ref, "spot": spot,
            "expected": expected, "sd": sd, "remaining": r}


def refresh_fv(client, st, feed, cl_feed):
    if not sim.supported_market(st):
        st.fv = None
        sim.cancel_all(st, time.time())
        return
    if time.time() - st.fv_ts < FV_REFRESH:
        return
    m = cl_model(cl_feed, SYMBOL[st.series["id"]], st.start, st.series["duration"],
                 int(time.time()))
    if not m:
        st.fv = None
        sim.cancel_all(st, time.time())
        return
    book = feed.book(st.market["tokens"]["Up"])
    if not book or book.get("bid") is None or book.get("ask") is None:
        st.fv = None
        sim.cancel_all(st, time.time())
        return
    mid = (book["bid"] + book["ask"]) / 2
    st.fv = (1 - SHRINK) * m["p_up"] + SHRINK * mid
    st.fv_ts = time.time()


def manage_quotes(st, feed, con, now):
    sim.quote(st, feed, con, "mm", now, DELTA, BASE_SHARES, MAX_NET, MAX_COST)


def handle_trades(trades, token_map, con, now):
    for tr in trades:
        if tr["side"] != "SELL":
            continue
        item = token_map.get(tr["token"])
        if not item:
            continue
        st, side = item
        for order, size in sim.print_fills(st, tr):
            cost = size * order["price"]
            st.shares[side] += size
            st.cost[side] += cost
            con.execute(
                "INSERT INTO mm_fills(ts,window_start,asset,token,side,price,size,cost) "
                "VALUES(?,?,?,?,?,?,?,?)",
                (int(now), st.start, st.series["id"], tr["token"], side,
                 order["price"], size, cost),
            )
            con.commit()
            try:
                exec_log.record(strategy="dual_mm", mode="paper_maker", token=tr["token"],
                                condition_id=st.market["condition_id"], window_start=st.start,
                                side="BUY", size=size, decision_ask=None, decision_bid=None,
                                decision_mid=None, fill_price=order["price"], fee=0,
                                latency_ms=max(0.0, (now - order["placed"]) * 1000),
                                queue_assumption="visible_queue_no_cancel_credit_250ms")
            except Exception:
                pass
            log.info("MM FILL [%s] %s %.2f @ %.3f (print %.3f x %.2f)",
                     st.series["id"], side, size, order["price"], tr["price"], tr["size"])


def settle_pending(client, con, pending, now):
    for st in list(pending):
        if now < st.start + st.series["duration"] + 30:
            continue
        if st.shares["Up"] <= 0 and st.shares["Down"] <= 0:
            pending.remove(st)
            continue
        winner = resolve_winner(client, st.market)
        if not winner:
            continue
        payout = st.shares[winner]
        cost = st.cost["Up"] + st.cost["Down"]
        pnl = payout - cost
        con.execute(
            "INSERT OR IGNORE INTO mm_trades(window_start,asset,up_shares,down_shares,"
            "up_cost,down_cost,winner,pnl,settled_at) VALUES(?,?,?,?,?,?,?,?,?)",
            (st.start, st.series["id"], st.shares["Up"], st.shares["Down"],
             st.cost["Up"], st.cost["Down"], winner, pnl, int(now)),
        )
        con.commit()
        log.info("MM SETTLED [%s] winner=%s up=%.0f down=%.0f pnl=%+.2f",
                 st.series["id"], winner, st.shares["Up"], st.shares["Down"], pnl)
        pending.remove(st)


def resolve_winner(client, market):
    winner = None
    try:
        data = pb.get_json(client, f"{pb.CLOB}/markets/{market['condition_id']}")
        flags = [t["outcome"] for t in data.get("tokens", []) if t.get("winner")]
        if flags:
            return flags[0]
    except Exception:
        pass
    return None


def load_market_any(client, series, start):
    market = pb.load_market(client, series, start)
    if market:
        return market
    slug = f"{series['slug']}-{start}"
    data = pb.get_json(client, f"{pb.GAMMA}/markets", slug=slug, closed="true")
    if not data:
        return None
    m = data[0]
    return {
        "slug": slug,
        "condition_id": m["conditionId"],
        "tokens": dict(zip(json.loads(m["outcomes"]), json.loads(m["clobTokenIds"]))),
        "question": m.get("question", ""),
    }


def settle_orphans(client, con, now):
    """Settle windows whose fills have no mm_trades (state lost on restart)."""
    rows = con.execute("""
        SELECT f.window_start, f.asset,
               SUM(CASE WHEN f.side='Up' THEN f.size ELSE 0 END),
               SUM(CASE WHEN f.side='Down' THEN f.size ELSE 0 END),
               SUM(CASE WHEN f.side='Up' THEN f.cost ELSE 0 END),
               SUM(CASE WHEN f.side='Down' THEN f.cost ELSE 0 END)
        FROM mm_fills f
        LEFT JOIN mm_trades t ON t.window_start=f.window_start AND t.asset=f.asset
        WHERE t.id IS NULL
        GROUP BY f.window_start, f.asset
    """).fetchall()
    for start, asset, up, down, uc, dc in rows:
        if now < start + pb.DURATIONS.get(asset, 300) + 30:
            continue
        series = next((s for s in SERIES if s["id"] == asset), None)
        if not series:
            continue
        market = load_market_any(client, series, start)
        if not market:
            continue
        winner = resolve_winner(client, market)
        if not winner:
            continue
        pnl = (up if winner == "Up" else down) - (uc + dc)
        con.execute(
            "INSERT OR IGNORE INTO mm_trades(window_start,asset,up_shares,down_shares,"
            "up_cost,down_cost,winner,pnl,settled_at) VALUES(?,?,?,?,?,?,?,?,?)",
            (start, asset, up, down, uc, dc, winner, pnl, int(now)),
        )
        con.commit()
        log.info("MM ORPHAN SETTLED [%s] winner=%s up=%.0f down=%.0f pnl=%+.2f",
                 asset, winner, up, down, pnl)


def main():
    con = db()
    feed = MMFeed()
    feed.start()
    cl_feed = ChainlinkFeed()
    cl_feed.start()
    log.info("dual-mm start db=%s shrink=%.2f delta=%.3f size=%d max_net=%d max_cost=%.0f",
             DB_PATH, SHRINK, DELTA, BASE_SHARES, MAX_NET, MAX_COST)
    active = {}
    pending = []
    with httpx.Client(headers={"User-Agent": "dualmm/1.0"}) as client:
        while True:
            now = int(time.time())
            try:
                for series in SERIES:
                    window = pb.current_window(now, series["duration"])
                    st = active.get(series["id"])
                    if not st or st.start != window:
                        if st:
                            pending.append(st)
                        market = pb.load_market(client, series, window)
                        if not market:
                            active.pop(series["id"], None)
                            continue
                        st = WinState(series, market, window)
                        active[series["id"]] = st
                    elapsed = now - st.start
                    if 30 <= elapsed <= 270:
                        refresh_fv(client, st, feed, cl_feed)
                        manage_quotes(st, feed, con, now)
                    else:
                        sim.cancel_all(st, time.time())

                tokens = []
                token_map = {}
                for st in active.values():
                    for side, tok in st.market["tokens"].items():
                        tokens.append(tok)
                        token_map[tok] = (st, side)
                feed.set_tokens(tokens)
                handle_trades(feed.drain_trades(), token_map, con, now)
                settle_pending(client, con, pending, now)
            except httpx.HTTPError as e:
                log.warning("http error: %s", e)
            except Exception:
                log.exception("loop error")
            time.sleep(POLL_SECONDS)


if __name__ == "__main__":
    main()
