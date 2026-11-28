import time

import paper_bot as pb
import rsi
import wvm

from .base import Strategy

SERIES = {s["id"]: s for s in pb.SERIES}


class WVMStrategy(Strategy):
    wants_trades = True

    def start(self, ctx):
        wvm.DB_PATH = self.cfg["db"]
        self.con = wvm.db()
        self.series = [SERIES[i] for i in self.series_ids]
        self.active = {}
        self.pending = []

    def stop(self, ctx):
        if self.con:
            try:
                self.con.close()
            except Exception:
                pass
            self.con = None
        self.active.clear()
        self.pending.clear()

    def run(self, ctx):
        p = rsi.load()
        wvm.SHRINK = float(p.get("wvm_shrink", self.cfg.get("shrink", 0.75)))
        wvm.DELTA = float(p.get("wvm_delta", self.cfg.get("delta", 0.01)))
        wvm.BASE_SHARES = int(p.get("wvm_base_shares", self.cfg.get("base_shares", 5)))
        wvm.MAX_NET = int(self.cfg.get("max_net", 20))
        wvm.MAX_COST = float(self.cfg.get("max_cost", 100))
        wvm.TAKE_MIN_EDGE = float(p.get("wvm_take_min_edge",
                                        self.cfg.get("take_min_edge", 0.02)))
        wvm.MAKE_MIN_TICKS = int(self.cfg.get("make_min_ticks", 1))
        for series in self.series:
            window = pb.current_window(ctx.now, series["duration"])
            st = self.active.get(series["id"])
            if not st or st.start != window:
                if st:
                    st.orders.clear()
                    st.pending_take.clear()
                    self.pending.append(st)
                market = ctx.cache.get((series["id"], window))
                if not market:
                    self.active.pop(series["id"], None)
                    continue
                st = wvm.State(series, market, window)
                wvm.rehydrate(self.con, st)
                self.active[series["id"]] = st
            st.portfolio = list(self.active.values()) + self.pending
            elapsed = ctx.now - st.start
            if 30 <= elapsed <= 270:
                wvm.refresh_fv(st, ctx.mm_feed, ctx.cl_feed)
                wvm.maker_quotes(st, ctx.mm_feed, self.con, ctx.now)
                wvm.taker_check(st, ctx.mm_feed, self.con, ctx.now)
            else:
                st.orders.clear()
                st.pending_take.clear()
        wvm.settle_pending(ctx.client, self.con, self.pending, ctx.now)

    def on_trades(self, trades, ctx):
        token_map = {}
        for st in self.active.values():
            for side, tok in st.market["tokens"].items():
                token_map[tok] = (st, side)
        wvm.handle_trades(trades, token_map, self.con, ctx.now)
