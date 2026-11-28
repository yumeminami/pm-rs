import time

import dual_mm
import paper_bot as pb
import rsi

from .base import Strategy

SERIES = {s["id"]: s for s in pb.SERIES}


class MMStrategy(Strategy):
    wants_trades = True

    def start(self, ctx):
        dual_mm.DB_PATH = self.cfg["db"]
        self.con = dual_mm.db()
        self.series = [SERIES[i] for i in self.series_ids]
        self.active = {}
        self.pending = []

    def stop(self, ctx):
        if self.con:
            try:
                dual_mm.settle_orphans(ctx.client, self.con, int(time.time()))
            except Exception:
                pass
            self.con.close()
            self.con = None
        self.active.clear()
        self.pending.clear()

    def rehydrate(self, st):
        rows = self.con.execute(
            "SELECT side, SUM(size), SUM(cost) FROM mm_fills "
            "WHERE window_start=? AND asset=? GROUP BY side",
            (st.start, st.series["id"]),
        ).fetchall()
        for side, size, cost in rows:
            if side in st.shares:
                st.shares[side] = size or 0.0
                st.cost[side] = cost or 0.0

    def run(self, ctx):
        p = rsi.load()
        dual_mm.SHRINK = float(p.get("mm_shrink", self.cfg.get("shrink", 0.75)))
        dual_mm.DELTA = float(p.get("mm_delta", self.cfg.get("delta", 0.01)))
        dual_mm.BASE_SHARES = int(p.get("mm_base_shares", self.cfg.get("base_shares", 5)))
        dual_mm.MAX_NET = int(self.cfg.get("max_net", 20))
        dual_mm.MAX_COST = float(self.cfg.get("max_cost", 100))
        dual_mm.FV_REFRESH = float(self.cfg.get("fv_refresh", 5))
        for series in self.series:
            window = pb.current_window(ctx.now, series["duration"])
            st = self.active.get(series["id"])
            if not st or st.start != window:
                if st:
                    st.orders.clear()
                    self.pending.append(st)
                market = ctx.cache.get((series["id"], window))
                if not market:
                    self.active.pop(series["id"], None)
                    continue
                st = dual_mm.WinState(series, market, window)
                self.rehydrate(st)
                self.active[series["id"]] = st
            st.portfolio = list(self.active.values()) + self.pending
            elapsed = ctx.now - st.start
            if 30 <= elapsed <= 270:
                dual_mm.refresh_fv(ctx.client, st, ctx.mm_feed, ctx.cl_feed)
                dual_mm.manage_quotes(st, ctx.mm_feed, self.con, ctx.now)
            else:
                st.orders.clear()
        dual_mm.settle_pending(ctx.client, self.con, self.pending, ctx.now)
        dual_mm.settle_orphans(ctx.client, self.con, ctx.now)

    def on_trades(self, trades, ctx):
        token_map = {}
        for st in self.active.values():
            for side, tok in st.market["tokens"].items():
                token_map[tok] = (st, side)
        dual_mm.handle_trades(trades, token_map, self.con, ctx.now)
