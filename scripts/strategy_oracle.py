"""Import-safe AST oracle for pinned r4 arithmetic and policy only.

No service module imports, network, feed threads or file-backed databases.
The caller supplies the clock, books, parameters and pre-decision portfolio.
The Python taker fill is eligibility evidence; it never enters the Rust account.
"""
import ast
import contextlib
import hashlib
import json
import math
import sqlite3
from pathlib import Path
from types import SimpleNamespace

if not __debug__:
    raise RuntimeError("pinned-source comparisons require Python assertions")

repo = Path(__file__).resolve().parents[1]
source = repo / "fixtures/strategy/r4-local"
manifest = json.loads((source / "provenance.json").read_text())
for row in manifest["files"]:
    assert hashlib.sha256((source / row["path"]).read_bytes()).hexdigest() == row["sha256"], row["path"]


def functions(file, names, owner=None):
    tree = ast.parse((source / file).read_text())
    body = tree.body if owner is None else next(n for n in tree.body if isinstance(n, ast.ClassDef) and n.name == owner).body
    selected = [n for n in body if isinstance(n, ast.FunctionDef) and n.name in names]
    assert {n.name for n in selected} == set(names)
    return compile(ast.Module(body=selected, type_ignores=[]), str(source / file), "exec")


clock = SimpleNamespace(now=0)
model_ns = dict(math=math, time=SimpleNamespace(time=lambda: clock.now / 1000), STALE_SECONDS=15,
          telemetry=SimpleNamespace(gauge=lambda *a, **kw: None))
exec(functions("paper_bot.py", ["cdf"]), model_ns)
model_ns["pb"] = SimpleNamespace(cdf=model_ns["cdf"])
exec(functions("chainlink_feed.py", ["spot", "reference_checked", "sigma_timed", "locked_integral"], "ChainlinkFeed"), model_ns)
exec(functions("dual_mm.py", ["cl_model"]), model_ns)


def model_reference(c):
    clock.now = c["now_ms"]
    points = [(t, p / 1_000_000) for t, p in c["spot"]]
    feed = SimpleNamespace(_lock=contextlib.nullcontext(), _spot={"btc/usd": points[-1]} if points else {},
        _spot_hist={"btc/usd": points}, _twap_hist={"btc/usd": [(t, p / 1_000_000) for t, p in c["twap"]]})
    for method in ("spot", "reference_checked", "sigma_timed", "locked_integral"):
        setattr(feed, method, lambda *a, name=method: model_ns[name](feed, *a))
    return model_ns["cl_model"](feed, "btc/usd", c["start_s"], c["duration_s"], c["now_ms"] // 1000)



def policy_functions(file, names):
    selected = [n for n in ast.parse((source / file).read_text()).body
                if isinstance(n, ast.FunctionDef) and n.name in names]
    assert {n.name for n in selected} == set(names)
    return compile(ast.Module(body=selected, type_ignores=[]), str(source / file), "exec")


policy_clock = SimpleNamespace(now=0)
sim = dict(time=SimpleNamespace(time=lambda: policy_clock.now / 1000), LATENCY=.25,
           FV_MAX_AGE=10, TOTAL_COST=200, TOTAL_NET=40)
exec(policy_functions("mm_simulation.py", ["cancel_all", "valid_fv", "room", "quote"]), sim)
wvm = dict(time=sim["time"], sim=SimpleNamespace(**sim))
exec(policy_functions("wvm.py", ["taker_check"]), wvm)


def policy_reference(c):
    ctx, pf, req = c["context"], c["portfolio"], c["request"]
    policy_clock.now = ctx["now_ms"]
    now = policy_clock.now / 1000
    states = {}
    con = sqlite3.connect(":memory:")
    con.execute("CREATE TABLE wvm_fills (ts,window_start,asset,token,side,role,price,size,fee,cost)")
    con.execute("CREATE TABLE wvm_trades (id,window_start,asset,pnl)")
    con.execute("INSERT INTO wvm_trades VALUES (1,0,'settled',?)", (pf["realized_micros"]/1e6,))
    for p in pf["positions"]:
        market = p["market"]
        fees = p["cost_micros"]//10
        st = states[market] = SimpleNamespace(
            series={"id": "btc5", "duration": 300},
            start=req.get("expires_ms", (ctx["now_ms"]//300_000*300+270)*1000)/1000-270,
            market={"tokens": {s: f"{market}-{s}" for s in ("Up", "Down")}},
            shares={"Up": p["up_micros"]/1e6, "Down": p["down_micros"]/1e6},
            cost={"Up": (p["cost_micros"]-fees)/1e6, "Down": 0}, fees=fees/1e6,
            orders={}, pending_take={}, retiring=[], taken=set(),
            fv=None if ctx["fair_value_ppt"] is None else ctx["fair_value_ppt"]/1e12,
            fv_ts=ctx["fair_value_at_ms"]/1000)
        for side in ("Up", "Down"):
            con.execute("INSERT INTO wvm_fills VALUES (0,?,?,?,?,?,?,?,?,?)",
                        (market, "btc5", st.market["tokens"][side], side, "seed", .5,
                         st.shares[side], st.fees if side == "Up" else 0, st.cost[side]))
    st = states[ctx["market"]]
    for other in states.values():
        other.portfolio = list(states.values())
    pending = req.get("pending")
    token = st.market["tokens"][ctx["outcome"]]
    old = None
    for r in pf["reservations"]:
        other = states[r["market"]]
        tok = other.market["tokens"][r["outcome"]]
        order = dict(side=r["outcome"], remaining=r["remaining_micros"]/1e6,
                     price=r["unit_cost_ppt"]/1e12, unit_cost=r["unit_cost_ppt"]/1e12,
                     placed=now-1, ready=now-.75, queue=7, expires=1_800_000_270)
        if r["id"] == req["old_maker"]:
            old = order
            other.orders[tok] = order
        elif pending and r["id"] == pending["reservation_id"]:
            order.update(price=pending["limit_pips"]/1e4, ready=pending["ready_ms"]/1000)
            other.pending_take[tok] = order
        else:
            order["cancel_ready"] = (r["cancel_ready_ms"] if r["cancel_ready_ms"] is not None else policy_clock.now+1_000_000)/1000
            other.retiring.append((tok, order))
    b = c["book"]
    book = {key: None if b[field] is None else b[field]/scale for key, field, scale in (
        ("bid", "bid_pips", 1e4), ("ask", "ask_pips", 1e4),
        ("bid_size", "bid_size_micros", 1e6), ("ask_size", "ask_size_micros", 1e6))}
    book["depth_ts"] = 0 if b["depth_at_ms"] is None else b["depth_at_ms"]/1000
    feed = SimpleNamespace(book=lambda t: book if t == token else None)
    lim = c["limits"]
    sim.update(TOTAL_COST=lim["total_cost_micros"]/1e6, TOTAL_NET=lim["total_net_micros"]/1e6)
    if req["kind"] == "maker":
        sim["quote"](st, feed, con, "wvm", now, req["delta_ppt"]/1e12,
                     req["base_qty_micros"]/1e6, lim["market_net_micros"]/1e6,
                     lim["market_cost_micros"]/1e6, req["min_edge_ppt"]/1e12)
        status = st.quote_status
        reason = status.get("reason") or status[ctx["outcome"]]["reason"]
        kept = st.orders.get(token)
        out = dict(reason=reason, keep=req["old_maker"] if old is not None and kept is old else None,
                   cancel=old is not None and any(o is old for _, o in st.retiring),
                   place=kept if kept is not old else None)
    else:
        if req["already_taken"]: st.taken.add(token)
        wvm.update(TAKER_RATE={"btc5": req["fee_rate_ppt"]/1e12}, TAKE_MIN_EDGE=req["min_edge_ppt"]/1e12,
                   BASE_SHARES=req["base_qty_micros"]/1e6, MAX_NET=lim["market_net_micros"]/1e6,
                   MAX_COST=lim["market_cost_micros"]/1e6)
        wvm["taker_check"](st, feed, con, now)
        status = st.taker_status
        reason = status.get("reason") or status[ctx["outcome"]]["reason"]
        fill = con.execute("SELECT price,size,fee FROM wvm_fills WHERE role='taker'").fetchone()
        out = dict(reason=reason, cancel=old is not None and any(o is old for _,o in st.retiring),
                   consume_pending=pending["reservation_id"] if pending and token not in st.pending_take else None,
                   pending=st.pending_take.get(token) if reason == "submitted_pending" else None, fill=fill)
    con.close()
    return out
