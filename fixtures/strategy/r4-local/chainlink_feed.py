#!/usr/bin/env python3
"""Polymarket RTDS feed: Chainlink spot + 60s TWAP for BTC/ETH."""

import asyncio
import collections
import json
import math
import logging
import threading
import time

import websockets

import telemetry

WS_URL = "wss://ws-live-data.polymarket.com"
SYMBOLS = ("btc/usd", "eth/usd")
STALE_SECONDS = 15

log = logging.getLogger("clfeed")


class ChainlinkFeed:
    def __init__(self):
        self._lock = threading.Lock()
        self._spot = {}          # sym -> (ts_ms, value)
        self._twap = {}          # sym -> (ts_ms, value)
        self._spot_hist = {s: collections.deque(maxlen=3600) for s in SYMBOLS}
        self._twap_hist = {s: collections.deque(maxlen=3600) for s in SYMBOLS}
        self._stop = False

    def start(self):
        threading.Thread(target=self._run, daemon=True, name="clfeed").start()

    def spot(self, sym):
        with self._lock:
            ts, v = self._spot.get(sym, (0, None))
        if v is not None and time.time() * 1000 - ts < STALE_SECONDS * 1000:
            telemetry.gauge("polybot.chainlink.age", (time.time() * 1000 - ts) / 1000,
                            symbol=sym, kind="spot")
            return v
        return None

    def twap(self, sym):
        with self._lock:
            ts, v = self._twap.get(sym, (0, None))
        if v is not None and time.time() * 1000 - ts < STALE_SECONDS * 1000:
            telemetry.gauge("polybot.chainlink.age", (time.time() * 1000 - ts) / 1000,
                            symbol=sym, kind="twap")
            return v
        return None

    def reference(self, sym, start_s):
        """Latest 60s TWAP at the window start (the price to beat).

        Reject values after the start: a feed that connected late must skip
        this window rather than use a mid-window TWAP as the reference.
        """
        cutoff = start_s * 1000
        with self._lock:
            hist = list(self._twap_hist.get(sym, ()))
        before = [(ts, v) for ts, v in hist if ts <= cutoff]
        if before:
            ts, v = before[-1]
            if cutoff - ts <= 5000:
                return v
        return None

    def sigma(self, sym, n=60):
        """Per-second sigma from Chainlink spot 1s log returns."""
        with self._lock:
            pts = list(self._spot_hist.get(sym, ()))[-(n + 1):]
        if len(pts) < 20:
            return None
        rets = []
        for (_, a), (_, b) in zip(pts, pts[1:]):
            if a > 0 and b > 0:
                rets.append((b - a) / a)
        if len(rets) < 10:
            return None
        mean = sum(rets) / len(rets)
        var = sum((r - mean) ** 2 for r in rets) / len(rets)
        return var ** 0.5

    def locked_sum(self, sym, t0_ms, t1_ms):
        """Average spot over [t0, t1] times the number of seconds; None if empty."""
        with self._lock:
            pts = [v for ts, v in self._spot_hist.get(sym, ()) if t0_ms <= ts <= t1_ms]
        if not pts:
            return None
        seconds = max(1, int((t1_ms - t0_ms) / 1000) + 1)
        return sum(pts) / len(pts) * seconds

    def reference_checked(self, sym, start_s):
        cutoff = start_s*1000
        with self._lock:
            pts = [(t,v) for t,v in self._twap_hist.get(sym, ()) if t <= cutoff]
        if not pts:
            return None
        ts, value = max(pts, key=lambda row: row[0])
        return value if cutoff-ts <= 1000 else None

    def sigma_timed(self, sym, n=60):
        """Per-second diffusion estimate; gaps are not silently called one second."""
        with self._lock:
            pts = sorted(dict(self._spot_hist.get(sym, ())).items())[-(n+1):]
        if len(pts) < 20 or not 0 <= time.time()*1000-pts[-1][0] <= 2500:
            return None
        steps = [((b[0]-a[0])/1000, math.log(b[1]/a[1]))
                 for a,b in zip(pts, pts[1:]) if a[1] > 0 and b[1] > 0]
        if len(steps) < 19 or any(not 0 < dt <= 2.5 for dt, _ in steps):
            return None
        elapsed = sum(dt for dt, _ in steps)
        drift = sum(r for _, r in steps)/elapsed
        return (sum((r-drift*dt)**2 for dt,r in steps)/elapsed)**.5

    def locked_integral(self, sym, t0_ms, t1_ms):
        """Causal step integral, in price-seconds; reject uncovered intervals."""
        if t1_ms == t0_ms:
            return 0.0
        if t1_ms < t0_ms:
            return None
        with self._lock:
            pts = sorted(dict(self._spot_hist.get(sym, ())).items())
        before = [(t,v) for t,v in pts if t <= t0_ms]
        if not before or t0_ms-before[-1][0] > 2500:
            return None
        points = [before[-1]] + [(t,v) for t,v in pts if t0_ms < t <= t1_ms]
        if t1_ms-points[-1][0] > 2500:
            return None
        total = 0.0
        for (t,v),(end,_) in zip(points, points[1:]+[(t1_ms,0)]):
            if end-t > 2500:
                return None
            total += v*(end-max(t,t0_ms))/1000
        return total

    def _run(self):
        while not self._stop:
            try:
                asyncio.run(self._session())
            except Exception as e:
                log.warning("rtds session ended: %s", e)
                time.sleep(1)

    async def _session(self):
        async with websockets.connect(WS_URL, ping_interval=20, ping_timeout=20,
                                      open_timeout=10, close_timeout=5) as ws:
            # Legacy RTDS symbol filters currently return snapshots only.
            # Subscribe to the public topics and filter SYMBOLS in _handle.
            subs = [{"topic": topic, "type": "*", "filters": ""}
                    for topic in ("crypto_prices_twap_sixty", "crypto_prices_chainlink")]
            await ws.send(json.dumps({"action": "subscribe", "subscriptions": subs}))
            telemetry.count("polybot.ws.connect", feed="chainlink")
            log.info("rtds connected")
            idle = 0
            last_ping = time.monotonic()
            while not self._stop:
                if time.monotonic() - last_ping >= 5:
                    await ws.send("PING")
                    last_ping = time.monotonic()
                try:
                    raw = await asyncio.wait_for(ws.recv(), timeout=5)
                except asyncio.TimeoutError:
                    idle += 1
                    if idle >= 6:
                        log.warning("rtds idle, reconnecting")
                        return
                    continue
                idle = 0
                if raw == "PONG":
                    continue
                try:
                    msg = json.loads(raw)
                except (json.JSONDecodeError, TypeError):
                    continue
                telemetry.count("polybot.ws.messages", feed="chainlink")
                try:
                    self._handle(msg)
                except Exception:
                    log.exception("rtds parse error")

    def _handle(self, msg):
        if not isinstance(msg, dict):
            return
        topic = msg.get("topic") or ""
        payload = msg.get("payload")
        if not isinstance(payload, dict):
            return
        sym = payload.get("symbol")
        if sym not in SYMBOLS:
            return
        if "data" in payload:
            for row in payload.get("data") or []:
                self._store(topic, sym, row)
            return
        self._store(topic, sym, payload)

    def _store(self, topic, sym, row):
        try:
            ts = int(row.get("timestamp") or 0)
            val = float(row.get("value"))
        except (TypeError, ValueError):
            return
        if ts <= 0:
            return
        with self._lock:
            if "twap" in topic:
                self._twap[sym] = (ts, val)
                self._twap_hist[sym].append((ts, val))
            else:
                self._spot[sym] = (ts, val)
                self._spot_hist[sym].append((ts, val))
