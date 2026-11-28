#!/usr/bin/env python3
"""Polymarket 5-minute Up/Down paper trading bot (BTC + ETH).

No private key, no orders: reads public order books, records hypothetical
fills in SQLite, and settles them from the resolved market.
"""

import json
import logging
import math
import os
import sqlite3
import statistics
import time
from datetime import datetime, timezone

import httpx

from ws_feed import MarketFeed

SERIES = [
    {"id": "BTC5", "name": "BTC", "symbol": "BTCUSDT", "slug": "btc-updown-5m",
     "duration": 300, "fee": 0.05},
    {"id": "ETH5", "name": "ETH", "symbol": "ETHUSDT", "slug": "eth-updown-5m",
     "duration": 300, "fee": 0.01},
    {"id": "ETH15", "name": "ETH", "symbol": "ETHUSDT", "slug": "eth-updown-15m",
     "duration": 900, "fee": 0.01},
    {"id": "BTC15", "name": "BTC", "symbol": "BTCUSDT", "slug": "btc-updown-15m",
     "duration": 900, "fee": 0.05},
    {"id": "SOL5", "name": "SOL", "symbol": "SOLUSDT", "slug": "sol-updown-5m",
     "duration": 300, "fee": 0.01},
    {"id": "XRP5", "name": "XRP", "symbol": "XRPUSDT", "slug": "xrp-updown-5m",
     "duration": 300, "fee": 0.01},
    {"id": "DOGE5", "name": "DOGE", "symbol": "DOGEUSDT", "slug": "doge-updown-5m",
     "duration": 300, "fee": 0.01},
    {"id": "BNB5", "name": "BNB", "symbol": "BNBUSDT", "slug": "bnb-updown-5m",
     "duration": 300, "fee": 0.01},
    {"id": "HYPE5", "name": "HYPE", "symbol": "HYPEUSDT", "slug": "hype-updown-5m",
     "duration": 300, "fee": 0.01},
]
DURATIONS = {s["id"]: s["duration"] for s in SERIES}
START_BANKROLL = float(os.environ.get("START_BANKROLL", "5000"))
RISK_PCT = float(os.environ.get("RISK_PCT", "0.002"))
SHRINK = float(os.environ.get("SHRINK", "0"))
MIN_STAKE = 5.0
EDGE_THRESHOLD = float(os.environ.get("EDGE_THRESHOLD", "0.03"))
MIN_ELAPSED_FRAC = 0.10
MAX_ELAPSED_FRAC = 0.90
POLL_SECONDS = 5

DB_PATH = os.environ.get("PAPER_DB", "/opt/polybot/paper.db")
GAMMA = "https://gamma-api.polymarket.com"
CLOB = "https://clob.polymarket.com"
BINANCE = "https://api.binance.com"

log = logging.getLogger("paperbot")
logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
logging.getLogger("httpx").setLevel(logging.WARNING)

SCHEMA = """CREATE TABLE trades (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    window_start INTEGER NOT NULL,
    asset TEXT NOT NULL DEFAULT 'BTC',
    slug TEXT, condition_id TEXT, side TEXT,
    entry_price REAL, shares REAL, fee_per_share REAL,
    p_model REAL, ev REAL, created_at INTEGER,
    outcome TEXT, won INTEGER, pnl REAL, settled_at INTEGER,
    source TEXT DEFAULT 'chainlink',
    UNIQUE(window_start, asset)
)"""


def db():
    con = sqlite3.connect(DB_PATH, timeout=15)
    con.execute("PRAGMA journal_mode=WAL")
    con.execute("PRAGMA busy_timeout=10000")
    con.execute("CREATE TABLE IF NOT EXISTS trades ("
                "id INTEGER PRIMARY KEY AUTOINCREMENT,"
                "window_start INTEGER NOT NULL,"
                "asset TEXT NOT NULL DEFAULT 'BTC',"
                "slug TEXT, condition_id TEXT, side TEXT,"
                "entry_price REAL, shares REAL, fee_per_share REAL,"
                "p_model REAL, ev REAL, created_at INTEGER,"
                "outcome TEXT, won INTEGER, pnl REAL, settled_at INTEGER,"
                "source TEXT DEFAULT 'chainlink',"
                "UNIQUE(window_start, asset))")
    cols = [r[1] for r in con.execute("PRAGMA table_info(trades)")]
    if "source" not in cols:
        con.execute("ALTER TABLE trades ADD COLUMN source TEXT DEFAULT 'chainlink'")
    if "asset" not in cols:
        log.info("migrating database: adding asset column")
        con.executescript(
            "ALTER TABLE trades RENAME TO trades_old;"
            + SCHEMA + ";"
            "INSERT INTO trades (id,window_start,asset,slug,condition_id,side,"
            "entry_price,shares,fee_per_share,p_model,ev,created_at,outcome,won,pnl,settled_at) "
            "SELECT id,window_start,'BTC',slug,condition_id,side,entry_price,shares,"
            "fee_per_share,p_model,ev,created_at,outcome,won,pnl,settled_at FROM trades_old;"
            "DROP TABLE trades_old;"
        )
    con.execute("UPDATE trades SET asset='BTC5' WHERE asset='BTC'")
    con.execute("UPDATE trades SET asset='ETH5' WHERE asset='ETH'")
    con.commit()
    return con


def get_json(client, url, **params):
    r = client.get(url, params=params, timeout=10)
    r.raise_for_status()
    return r.json()


def current_window(now, duration):
    return now - now % duration


def load_market(client, series, start):
    slug = f"{series['slug']}-{start}"
    data = get_json(client, f"{GAMMA}/markets", slug=slug)
    if not data:
        return None
    m = data[0]
    tokens = dict(zip(json.loads(m["outcomes"]), json.loads(m["clobTokenIds"])))
    return {
        "slug": slug,
        "condition_id": m["conditionId"],
        "tokens": tokens,
        "question": m["question"],
        "description": m.get("description", ""),
        "resolution_source": m.get("resolutionSource", ""),
        "tick": float(m.get("orderPriceMinTickSize", 0.01)),
        "neg_risk": bool(m.get("negRisk", False)),
    }


def binance_1s(client, symbol, start, end):
    k = get_json(
        client, f"{BINANCE}/api/v3/klines", symbol=symbol, interval="1s",
        startTime=start * 1000, endTime=end * 1000, limit=1000,
    )
    return [(int(x[0]) // 1000, float(x[4])) for x in k]


def binance_1m(client, symbol, start):
    k = get_json(
        client, f"{BINANCE}/api/v3/klines", symbol=symbol, interval="1m",
        startTime=(start - 3600) * 1000, endTime=start * 1000, limit=70,
    )
    return [(int(x[0]) // 1000, float(x[4])) for x in k]


def best_ask(client, token, feed):
    ask = feed.best_ask(token) if feed else None
    if ask is not None:
        return ask
    b = get_json(client, f"{CLOB}/book", token_id=token)
    asks = [float(x["price"]) for x in (b.get("asks") or [])]
    return min(asks) if asks else None


def sigma_per_sec(k1m):
    ps = [p for _, p in k1m]
    rs = [math.log(ps[i] / ps[i - 1]) for i in range(1, len(ps)) if ps[i - 1] > 0 and ps[i] > 0]
    if len(rs) < 10:
        return None
    return statistics.stdev(rs) / math.sqrt(60)


def cdf(x):
    return 0.5 * (1 + math.erf(x / math.sqrt(2)))


SYMBOL = {"BTC5": "btc/usd", "ETH5": "eth/usd", "ETH15": "eth/usd"}
_CL_FEED = None


def chainlink_feed():
    global _CL_FEED
    if _CL_FEED is None:
        from chainlink_feed import ChainlinkFeed
        _CL_FEED = ChainlinkFeed()
        _CL_FEED.start()
    return _CL_FEED


def cl_model(feed, sym, start, duration, now):
    ref = feed.reference(sym, start)
    spot = feed.spot(sym)
    sig = feed.sigma(sym)
    if ref is None or spot is None or sig is None or sig <= 0:
        return None
    r = max(0, duration - (now - start))
    if r >= 60:
        expected = spot
        var_factor = max(0.1, r - 39.5)
    else:
        locked = feed.locked_sum(sym, (start + duration - 60) * 1000, now * 1000)
        if locked is None:
            return None
        expected = (locked + spot * r) / 60.0
        var_factor = max(0.01, (r / 60.0) ** 2 * (r / 3.0))
    sd = sig * spot * math.sqrt(var_factor)
    if sd <= 0:
        return None
    return cdf((expected - ref) / sd)


def current_equity(con):
    pnl = con.execute("SELECT COALESCE(SUM(pnl),0) FROM trades "
                      "WHERE settled_at IS NOT NULL").fetchone()[0]
    return START_BANKROLL + pnl


def try_trade(client, con, series, market, start, now, feed):
    t0_ns = time.monotonic_ns()
    duration = series["duration"]
    elapsed = now - start
    if elapsed < duration * MIN_ELAPSED_FRAC or elapsed > duration * MAX_ELAPSED_FRAC:
        return
    if con.execute("SELECT 1 FROM trades WHERE window_start=? AND asset=?",
                   (start, series["id"])).fetchone():
        return

    if not market:
        return

    p_up = cl_model(chainlink_feed(), SYMBOL[series["id"]], start, duration, now)
    if p_up is None:
        return

    ask_up = best_ask(client, market["tokens"]["Up"], feed)
    ask_down = best_ask(client, market["tokens"]["Down"], feed)
    if ask_up is None or ask_down is None:
        return
    if SHRINK:
        mid_up = (ask_up + (1 - ask_down)) / 2
        p_up = (1 - SHRINK) * p_up + SHRINK * mid_up
    candidates = []
    for side, ask in (("Up", ask_up), ("Down", ask_down)):
        fee = series["fee"] * ask * (1 - ask)
        p_win = p_up if side == "Up" else 1 - p_up
        candidates.append((p_win - ask - fee, side, ask, fee, p_win))
    if not candidates:
        return

    ev, side, ask, fee, p_win = max(candidates)
    if ev <= EDGE_THRESHOLD:
        return

    stake = max(MIN_STAKE, round(current_equity(con) * RISK_PCT, 2))
    shares = stake / ask
    con.execute(
        "INSERT INTO trades(window_start,asset,slug,condition_id,side,entry_price,"
        "shares,fee_per_share,p_model,ev,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        (start, series["id"], market["slug"], market["condition_id"], side, ask,
         shares, fee, p_win, ev, int(time.time())),
    )
    con.commit()
    try:
        raw_mid = (ask_up + (1 - ask_down)) / 2
        mid_side = raw_mid if side == "Up" else 1 - raw_mid
        exec_log.record(strategy=globals().get("BOT_NAME", "paper"), mode="paper",
                        token=market["tokens"][side], condition_id=market["condition_id"],
                        window_start=start, side="BUY", size=shares, decision_ask=ask,
                        decision_bid=None, decision_mid=mid_side, fill_price=ask,
                        fee=fee * shares,
                        latency_ms=(time.monotonic_ns() - t0_ns) / 1e6,
                        queue_assumption="taker", book_ask=ask)
    except Exception:
        pass
    log.info("PAPER BUY [%s] %s $%.2f @ %.4f shares=%.2f P=%.3f EV=%.3f | %s",
             series["id"], side, stake, ask, shares, p_win, ev, market["question"])


def settle(client, con, now):
    rows = con.execute(
        "SELECT id,slug,asset,condition_id,side,entry_price,shares,fee_per_share,window_start "
        "FROM trades WHERE settled_at IS NULL"
    ).fetchall()
    for tid, slug, asset, condition_id, side, ask, shares, fee, window_start in rows:
        duration = DURATIONS.get(asset, 300)
        if now < window_start + duration + 30:
            continue
        winner = None
        try:
            data = get_json(client, f"{CLOB}/markets/{condition_id}")
            flags = [t["outcome"] for t in data.get("tokens", []) if t.get("winner")]
            if flags:
                winner = flags[0]
        except Exception:
            pass
        if not winner:
            try:
                data = get_json(client, f"{GAMMA}/markets", slug=slug, closed="true")
                if data:
                    prices = [float(x) for x in json.loads(data[0]["outcomePrices"])]
                    if max(prices) >= 0.99:
                        winner = "Up" if prices[0] > 0.5 else "Down"
            except Exception:
                pass
        if not winner:
            continue
        won = 1 if winner == side else 0
        pnl = shares * (won - ask) - shares * fee
        con.execute(
            "UPDATE trades SET outcome=?,won=?,pnl=?,settled_at=? WHERE id=?",
            (winner, won, pnl, int(time.time()), tid),
        )
        con.commit()
        log.info("SETTLED [%s] %s %s won=%s pnl=%+.2f", asset, slug, side, bool(won), pnl)


def daily_report(con, day):
    n, wins, staked, pnl = con.execute(
        "SELECT COUNT(*), SUM(won), SUM(shares*entry_price), SUM(pnl) FROM trades "
        "WHERE settled_at IS NOT NULL AND date(settled_at,'unixepoch')=?", (day,)
    ).fetchone()
    if n:
        log.info("DAILY %s trades=%d win_rate=%.1f%% staked=$%.2f pnl=$%+.2f roi=%+.2f%%",
                 day, n, 100 * (wins or 0) / n, staked or 0, pnl or 0,
                 100 * (pnl or 0) / (staked or 1))


def main():
    con = db()
    log.info("paper bot start db=%s shrink=%.2f threshold=%.3f risk=%.4f",
             DB_PATH, SHRINK, EDGE_THRESHOLD, RISK_PCT)
    feed = MarketFeed()
    feed.start()
    last_report = None
    cache = {}
    with httpx.Client(headers={"User-Agent": "polybot/1.0"}) as client:
        while True:
            now = int(time.time())
            try:
                settle(client, con, now)
                tokens = []
                for series in SERIES:
                    window = current_window(now, series["duration"])
                    cached = cache.get(series["id"])
                    if not cached or cached[0] != window:
                        market = load_market(client, series, window)
                        if not market:
                            cache.pop(series["id"], None)
                            continue
                        cached = (window, market)
                        cache[series["id"]] = cached
                    w, market = cached
                    tokens.extend(market["tokens"].values())
                    try_trade(client, con, series, market, w, now, feed)
                feed.set_tokens(tokens)
                today = datetime.now(timezone.utc).strftime("%Y-%m-%d")
                if today != last_report:
                    if last_report:
                        daily_report(con, last_report)
                    last_report = today
            except httpx.HTTPError as e:
                log.warning("http error: %s", e)
            except Exception:
                log.exception("loop error")
            time.sleep(POLL_SECONDS)


if __name__ == "__main__":
    main()
