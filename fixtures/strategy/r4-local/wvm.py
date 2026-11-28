#!/usr/bin/env python3
"""WVM — maker + taker hybrid paper bot, EV-first.

Maker leg : post-only bids on Up & Down at FV - delta - skew; fills when a SELL
            print crosses the bid (maker_front_assumed).
Taker leg : when best ask is cheaper than FV minus taker fee and a min edge,
            record a taker BUY (fee charged).
Settles at expiry; PnL = payout - cost - fees. Records to paper_wvm.db.
"""
import json
import logging
import os
import sqlite3
import time

import httpx

import dual_mm
import paper_bot as pb
import mm_simulation as sim

DB_PATH = os.environ.get("WVM_DB", "/opt/polybot/paper_wvm.db")
SHRINK = 0.75
DELTA = 0.01
BASE_SHARES = 5
MAX_NET = 20
MAX_COST = 100.0
FV_REFRESH = 5
MAKE_MIN_TICKS = 1
TAKE_MIN_EDGE = 0.02

SERIES = [s for s in pb.SERIES if s["id"] in ("BTC5", "ETH5")]
SYMBOL = {"BTC5": "btc/usd", "ETH5": "eth/usd"}
TAKER_RATE = {"BTC5": 0.05, "ETH5": 0.01}

log = logging.getLogger("wvm")
logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
logging.getLogger("httpx").setLevel(logging.WARNING)


def db(path=None):
    con = sqlite3.connect(path or DB_PATH, timeout=15)
    con.execute("PRAGMA journal_mode=WAL")
    con.execute("""CREATE TABLE IF NOT EXISTS wvm_fills (
        id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER, window_start INTEGER,
        asset TEXT, token TEXT, side TEXT, role TEXT, price REAL, size REAL,
        fee REAL, cost REAL)""")
    con.execute("""CREATE TABLE IF NOT EXISTS wvm_trades (
        id INTEGER PRIMARY KEY AUTOINCREMENT, window_start INTEGER NOT NULL,
        asset TEXT NOT NULL, up_shares REAL, down_shares REAL, up_cost REAL,
        down_cost REAL, fees REAL, winner TEXT, pnl REAL, settled_at INTEGER,
        UNIQUE(window_start, asset))""")
    con.commit()
    return con


class State:
    __slots__ = ("series", "market", "start", "orders", "shares", "cost",
                 "fees", "fv", "fv_ts", "taken", "pending_take", "portfolio", "retiring",
                 "model_status", "quote_status", "taker_status")

    def __init__(self, series, market, start):
        self.series = series
        self.market = market
        self.start = start
        self.orders = {}
        self.retiring = []
        self.shares = {"Up": 0.0, "Down": 0.0}
        self.cost = {"Up": 0.0, "Down": 0.0}
        self.fees = 0.0
        self.fv = None
        self.fv_ts = 0.0
        self.taken = set()
        self.pending_take = {}
        self.portfolio = [self]


def refresh_fv(st, feed, cl_feed):
    st.model_status = {"checked_at": time.time()}
    if not sim.supported_market(st):
        st.model_status["reason"] = "unsupported_market_rules"
        st.fv = None
        sim.cancel_all(st, time.time())
        return
    if time.time() - st.fv_ts < FV_REFRESH:
        st.model_status["reason"] = "cached_fv"
        return
    m = dual_mm.cl_model(cl_feed, SYMBOL[st.series["id"]], st.start,
                         st.series["duration"], int(time.time()), st.model_status)
    if not m:
        st.model_status["reason"] = "model_inputs_unavailable"
        st.fv = None
        sim.cancel_all(st, time.time())
        return
    book = feed.book(st.market["tokens"]["Up"])
    if not book or book.get("bid") is None or book.get("ask") is None:
        st.model_status["reason"] = "missing_book"
        st.fv = None
        sim.cancel_all(st, time.time())
        return
    mid = (book["bid"] + book["ask"]) / 2
    st.fv = (1 - SHRINK) * m["p_up"] + SHRINK * mid
    st.fv_ts = time.time()
    st.model_status["reason"] = "ready"


def maker_quotes(st, feed, con, now):
    sim.quote(st, feed, con, "wvm", now, DELTA, BASE_SHARES, MAX_NET, MAX_COST, .01 * MAKE_MIN_TICKS)


def taker_check(st, feed, con, now):
    now = max(now, time.time())
    st.taker_status = {"checked_at": now}
    if not sim.valid_fv(st, now):
        st.taker_status["reason"] = "invalid_fv"
        return
    rate = TAKER_RATE[st.series["id"]]
    for side in ("Up", "Down"):
        status = st.taker_status[side] = {}
        token = st.market["tokens"][side]
        if token in st.taken:
            status["reason"] = "already_taken"
            continue
        book = feed.book(token)
        pending = st.pending_take.get(token)
        if pending and now < pending["ready"]:
            status["reason"] = "latency_wait"
            continue
        if pending:
            st.pending_take.pop(token)
        if not book or book.get("ask") is None:
            status["reason"] = "missing_ask"
            continue
        ask = book["ask"]
        fee = rate * ask * (1-ask)
        fv = st.fv if side == "Up" else 1-st.fv
        status.update(edge=fv-ask-fee, required_edge=TAKE_MIN_EDGE)
        if fv-ask-fee < TAKE_MIN_EDGE:
            status["reason"] = "insufficient_edge"
            continue
        old = st.orders.pop(token, None)
        if old:
            old["cancel_ready"] = now+sim.LATENCY
            st.retiring.append((token, old))
        size = sim.room(st, con, "wvm", side, ask+fee, BASE_SHARES, MAX_NET, MAX_COST)
        if size <= 1e-9:
            status["reason"] = "risk_limit"
            continue
        if pending is None:
            status["reason"] = "submitted_pending"
            st.pending_take[token] = dict(price=ask, unit_cost=ask+fee,
                side=side, remaining=size, ready=now+sim.LATENCY)
            continue
        # FOK at the decision limit after latency. Unknown/stale depth is unevaluable.
        size = pending["remaining"]
        if (ask > pending["price"] or book.get("ask_size") is None
                or book["ask_size"] < size or book.get("depth_ts", 0) < pending["ready"]
                or now-book["depth_ts"] > 2
                or sim.room(st, con, "wvm", side, ask+fee, size, MAX_NET, MAX_COST) < size):
            status["reason"] = "fok_price_depth_or_risk_failed"
            continue
        c, fee_total = size*ask, size*fee
        status["reason"] = "filled"
        st.shares[side] += size
        st.cost[side] += c
        st.fees += fee_total
        st.taken.add(token)
        con.execute(
            "INSERT INTO wvm_fills(ts,window_start,asset,token,side,role,price,size,fee,cost) "
            "VALUES(?,?,?,?,?,?,?,?,?,?)",
            (int(now), st.start, st.series["id"], token, side, "taker", ask,
             size, fee_total, c))
        con.commit()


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
                "INSERT INTO wvm_fills(ts,window_start,asset,token,side,role,price,size,fee,cost) "
                "VALUES(?,?,?,?,?,?,?,?,?,?)",
                (int(now), st.start, st.series["id"], tr["token"], side, "maker",
                 order["price"], size, 0.0, cost))
            con.commit()
            log.info("WVM MAKER [%s] %s %.2f @ %.3f (print %.3f)",
                     st.series["id"], side, size, order["price"], tr["price"])


def _winner(client, market):
    # Only explicit official winner flags; a 0.99 market price is not settlement.
    return dual_mm.resolve_winner(client, market)


def rehydrate(con, st):
    st.shares = {"Up": 0.0, "Down": 0.0}
    st.cost = {"Up": 0.0, "Down": 0.0}
    st.fees = 0.0
    for side, size, cost, fees in con.execute(
            "SELECT side,SUM(size),SUM(cost),SUM(fee) FROM wvm_fills "
            "WHERE window_start=? AND asset=? GROUP BY side", (st.start, st.series["id"])):
        st.shares[side], st.cost[side] = size, cost
        st.fees += fees or 0
    st.taken = {r[0] for r in con.execute(
        "SELECT DISTINCT token FROM wvm_fills WHERE window_start=? AND asset=? AND role='taker'",
        (st.start, st.series["id"]))}


def settle_orphans(client, con, now):
    rows = con.execute("""SELECT f.window_start,f.asset,
        SUM(CASE WHEN f.side='Up' THEN f.size ELSE 0 END) up,
        SUM(CASE WHEN f.side='Down' THEN f.size ELSE 0 END) dn,
        SUM(CASE WHEN f.side='Up' THEN f.cost ELSE 0 END) uc,
        SUM(CASE WHEN f.side='Down' THEN f.cost ELSE 0 END) dc,
        SUM(f.fee) fees
        FROM wvm_fills f LEFT JOIN wvm_trades t
          ON f.window_start=t.window_start AND f.asset=t.asset
        GROUP BY f.window_start,f.asset
        HAVING t.id IS NULL OR abs(up-t.up_shares)>1e-8 OR abs(dn-t.down_shares)>1e-8
          OR abs(uc-t.up_cost)>1e-8 OR abs(dc-t.down_cost)>1e-8 OR abs(fees-t.fees)>1e-8
        """).fetchall()
    for start, asset, up, dn, uc, dc, fees in rows:
        if now < start + pb.DURATIONS.get(asset, 300) + 30:
            continue
        series = next(s for s in SERIES if s['id'] == asset)
        try:
            market = dual_mm.load_market_any(client, series, start)
        except httpx.HTTPError as exc:
            log.warning("settlement unavailable %s %s: %s", asset, start, exc)
            continue
        if not market:
            continue
        winner = _winner(client, market)
        if not winner:
            continue
        pnl = (up if winner == 'Up' else dn)-uc-dc-fees
        con.execute("""INSERT INTO wvm_trades(window_start,asset,up_shares,down_shares,
            up_cost,down_cost,fees,winner,pnl,settled_at) VALUES(?,?,?,?,?,?,?,?,?,?)
            ON CONFLICT(window_start,asset) DO UPDATE SET up_shares=excluded.up_shares,
            down_shares=excluded.down_shares,up_cost=excluded.up_cost,
            down_cost=excluded.down_cost,fees=excluded.fees,winner=excluded.winner,
            pnl=excluded.pnl,settled_at=excluded.settled_at""",
            (start, asset, up, dn, uc, dc, fees, winner, pnl, int(now)))
        con.commit()


def settle_pending(client, con, pending, now):
    settle_orphans(client, con, now)
    pending[:] = [st for st in pending if not con.execute(
        'SELECT 1 FROM wvm_trades WHERE window_start=? AND asset=?',
        (st.start, st.series['id'])).fetchone()]
