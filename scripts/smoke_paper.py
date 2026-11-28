#!/usr/bin/env python3
"""Real paper engine/ctl processes against an independent public WebSocket peer.

Decimal monetary expectations come from the scenario, not Rust output. No keys,
authenticated requests, exchange orders or live-market profitability claims.
"""
import argparse
import base64
import hashlib
import json
import os
import queue
import socket
import struct
import subprocess
import tempfile
import threading
import time
from decimal import Decimal, ROUND_CEILING
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/release/pm-engine"))
parser.add_argument("--legacy-binary", type=Path, help="Verify execution-bearing journals with the retained paper executable")
parser.add_argument("--crash", action="store_true")
args = parser.parse_args()
engine = args.binary.resolve()
legacy = args.legacy_binary.resolve() if args.legacy_binary else None
ctl = engine.with_name("pm-ctl")
condition = "0x" + "03" * 32
errors, peers, processes = [], [], []
stop = threading.Event()


def stamp():
    return time.time_ns() // 1_000_000


def snapshot(bid="0.4", ask="0.5", bid_size="3", ask_size="20"):
    return dict(event_type="book", market=condition, asset_id="1234", timestamp=str(stamp()),
                bids=[dict(price=bid, size=bid_size)], asks=[dict(price=ask, size=ask_size)])


def packet(payload):
    n = len(payload)
    return (b"\x81" + (bytes([n]) if n < 126 else b"\x7e" + struct.pack("!H", n)) + payload)


class Peer(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def emit(self, value):
        self.outgoing.put(json.dumps(value, separators=(",", ":")).encode())

    def do_GET(self):
        self.close_connection = True
        self.outgoing, self.subscribed = queue.Queue(), threading.Event()
        try:
            assert self.path == "/ws/market"
            assert not self.headers.get("Authorization")
            assert not any(k.lower().startswith("poly_") for k in self.headers)
            key = self.headers["Sec-WebSocket-Key"]
            accept = base64.b64encode(hashlib.sha1(
                (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.wfile.flush()
            peers.append(self)
            self.connection.settimeout(0.02)
            pending = bytearray()
            while not stop.is_set():
                while not self.outgoing.empty():
                    self.connection.sendall(packet(self.outgoing.get_nowait()))
                try:
                    block = self.connection.recv(4096)
                    if not block:
                        return
                    pending.extend(block)
                except socket.timeout:
                    continue
                while len(pending) >= 2:
                    first, second = pending[0], pending[1]
                    assert first & 128 and second & 128 and not first & 112
                    n, offset = second & 127, 2
                    if n == 126:
                        if len(pending) < 4:
                            break
                        n, offset = int.from_bytes(pending[2:4], "big"), 4
                    assert n <= 4096
                    if len(pending) < offset + 4 + n:
                        break
                    mask = pending[offset:offset + 4]
                    body = bytes(v ^ mask[i % 4] for i, v in enumerate(pending[offset + 4:offset + 4 + n]))
                    del pending[:offset + 4 + n]
                    if first & 15 == 8:
                        return
                    assert first & 15 == 1
                    if body == b"PING":
                        self.outgoing.put(b"PONG")
                    else:
                        assert not self.subscribed.is_set(), "no order/user request on public socket"
                        assert json.loads(body) == dict(type="market", assets_ids=["1234"])
                        self.subscribed.set()
                        self.emit(snapshot())
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as error:
            errors.append(repr(error))


class Server(ThreadingHTTPServer):
    daemon_threads = True


def invoke(binary, *words, ok=True):
    result = subprocess.run([str(binary), *map(str, words)], capture_output=True, text=True, timeout=12)
    assert not errors, errors
    assert (result.returncode == 0) == ok, (words, result.stderr, result.stdout)
    return json.loads(result.stdout) if ok else result.stderr + result.stdout


def wait(fn, seconds=12):
    deadline = time.monotonic() + seconds
    while True:
        assert not errors, errors
        result = fn()
        if result:
            return result
        assert time.monotonic() < deadline, "scenario wait expired"
        time.sleep(0.025)


def micro(value):
    return int((Decimal(value) * 1_000_000).to_integral_value(rounding=ROUND_CEILING))


def scenario(root, server, model, crash=False):
    root.mkdir(mode=0o700)
    journal, config_file, sock = root / "journal", root / "config.json", root / "ctl.sock"
    config = dict(paper_version=1, parser_version=2, token="1234", model=model,
                  source=dict(version=1, endpoint=f"ws://127.0.0.1:{server.server_port}/ws/market", condition_id=condition),
                  cash_micros=100_000_000, shares_micros=0, tick_pips=100, market_end_ms=stamp()+600_000,
                  book_max_age_ms=60_000, submit_latency_ms=0, cancel_latency_ms=50, settlement_delay_ms=4000,
                  maker_fee_bps=100, taker_fee_bps=200, late_window_ms=60_000,
                  profitable_rollback_bps=10000, unprofitable_rollback_bps=0, seed=7)
    config_file.write_text(json.dumps(config))
    invoke(engine, "paper-init", journal, config_file)
    assert "foreign engine record" in invoke(engine, "info", journal, ok=False)
    session = 1

    def info():
        return invoke(ctl, "info", sock)["data"]

    def command(action, *words, ok=True):
        return invoke(ctl, action, sock, session, "paper-" + action, *words, ok=ok)

    def start(fault=False):
        before = len(peers)
        env = dict(os.environ)
        if fault:
            env["PM_ENGINE_PAUSE_AT"] = "after-paper-fill-commit"
        process = subprocess.Popen([str(engine), "paper-serve", str(journal), str(sock)],
                                   env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        processes.append(process)
        lines = queue.Queue()

        def consume():
            for line in process.stdout:
                lines.put(line)
        threading.Thread(target=consume, daemon=True).start()
        wait(lambda: len(peers) > before and peers[-1].subscribed.is_set())
        wait(lambda: info()["feed_ready"])
        assert process.poll() is None, process.stderr.read()
        return process, lines, peers[-1]

    def input_file(id_, size="1", price="0.4", kind="GTD", side="BUY", budget=None):
        path = root / f"order-{id_}.json"
        path.write_text(json.dumps(dict(id=id_, token="1234", side=side, price=price,
            size=size if budget is None else None, cash_budget=budget, kind=kind,
            expiration=(config["market_end_ms"] // 1000) if kind == "GTD" else 0, post_only=False)))
        return path

    process, lines, peer = start(crash)
    assert info()["runtime"]["paused"]
    command("resume", "scenario")
    if crash:
        path = input_file(1, price="0.5")
        call = subprocess.Popen([str(ctl), "place", str(sock), "1", "crash-fill", str(path)],
                                text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        processes.append(call)
        assert lines.get(timeout=10).strip() == "CHECKPOINT after-paper-fill-commit"
        process.kill()
        assert process.wait(5) == -9
        call.communicate(timeout=12)
        recovered = invoke(engine, "paper-info", journal)
        assert recovered["execution_count"] == 1 and recovered["balances"]["available_cash"] == 99_490_000
        session = 2
        process, lines, peer = start()
        assert info()["runtime"]["paused"] and info()["execution_count"] == 1
        command("shutdown", "crash verified")
        assert process.wait(6) == 0
        assert invoke(engine, "paper-info", journal)["execution_count"] == 1
        return dict(model=model, committed_fill_sigkill=True, duplicate_execution=False)

    command("place", input_file(1, "2"))
    peer.emit(snapshot(bid_size="5"))
    wait(lambda: info()["book"]["best_bid"]["size_micros"] == 5_000_000)
    command("place", input_file(2))
    peer.emit(dict(event_type="last_trade_price", market=condition, asset_id="1234",
                   timestamp=str(stamp()), price="0.4", side="sell", size="6"))
    maker_shares = 2 if model == "conservative" else 3
    wait(lambda: info()["balances"]["exposure_shares"] == maker_shares * 1_000_000)
    rejected = command("place", input_file(8, side="SELL", price="0.9"))["data"]
    assert rejected["orders"]["8"]["reason"] == "insufficient-funds"
    command("cancel-all")
    wait(lambda: not info()["runtime"]["cancel_all"])
    command("resume", "takers")
    command("place", input_file(3, "5", "0.5", "FAK"))
    before = info()["execution_count"]
    command("place", input_file(4, "30", "0.5", "FOK"))
    assert info()["execution_count"] == before
    command("place", input_file(5, "30", "0.5", "FAK"))
    peer.emit(snapshot(bid_size="5"))
    wait(lambda: info()["book"]["sequence"] >= 4)
    before = info()["execution_count"]
    command("place", input_file(6, "1", "0.5", "FAK"))
    assert info()["execution_count"] == before, "unchanged quotes replenished shadow depth"
    peer.emit(snapshot(bid="0.3", ask="0.35", ask_size="10"))
    wait(lambda: info()["book"]["best_ask"]["price_pips"] == 3500)
    command("place", input_file(7, price="0.4", kind="FOK", budget="2.2"))
    expected_shares = maker_shares * 1_000_000 + 20_000_000 + 6_285_714
    expected_cost = micro(Decimal(maker_shares)*Decimal("0.4")*Decimal("1.01") + Decimal("10")*Decimal("1.02") + Decimal("2.2")*Decimal("1.02"))
    state = wait(lambda: (v if (v := info())["balances"]["settled_shares"] == expected_shares else None))
    assert state["balances"]["available_cash"] == 100_000_000 - expected_cost, state["balances"]
    assert state["balances"]["reserved_cash"] == 0
    assert all(o["order_hash"] is None for o in state["matching"])
    command("place", input_file(9, price="0.2"))
    gaps = info()["coverage_gaps"]
    peer.emit(dict(event_type="unknown"))
    wait(lambda: info()["coverage_gaps"] > gaps and info()["orders"]["9"]["phase"] == "finished")
    final = command("shutdown", "scenario complete")["data"]
    assert process.wait(6) == 0, process.stderr.read()
    offline = invoke(engine, "paper-info", journal)
    assert offline == final
    assert invoke(engine, "paper-info", journal) == offline
    if legacy:
        assert invoke(legacy, "paper-info", journal) == offline
    session = 2
    process, lines, peer = start()
    assert info()["runtime"]["paused"] and info()["balances"] == offline["balances"]
    invoke(ctl, "resume", sock, 1, "stale", "stale", ok=False)
    command("shutdown", "restart verified")
    assert process.wait(6) == 0
    if legacy:
        assert invoke(legacy, "paper-info", journal) == invoke(engine, "paper-info", journal)
    return dict(model=model, maker_shares=maker_shares, expected_cash=100_000_000-expected_cost,
                expected_shares=expected_shares, decimal_oracle=True, offline_identical=True,
                gap_canceled=True, restart_paused=True, provisional_credit_rejected=True)


with tempfile.TemporaryDirectory(prefix="pm-paper-") as temporary:
    root = Path(temporary)
    server = Server(("127.0.0.1", 0), Peer)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        results = [scenario(root / model, server, model) for model in ("conservative", "optimistic")]
        if args.crash:
            results.append(scenario(root / "crash", server, "optimistic", crash=True))
        config_file = root / "optimistic/config.json"
        raw = json.loads(config_file.read_text())
        raw["private_key"] = "must-reject"
        config_file.write_text(json.dumps(raw))
        assert "unknown field" in invoke(engine, "paper-init", root / "credentials", config_file, ok=False)
        invoke(engine, "init", root / "live", 1_000_000, "1234")
        assert "foreign paper record" in invoke(engine, "paper-info", root / "live", ok=False)
        assert not errors, errors
        print(json.dumps(dict(engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(), results=results,
                              legacy_binary_sha256=hashlib.sha256(legacy.read_bytes()).hexdigest() if legacy else None,
                              cross_version_replay_verified=legacy is not None,
                              credential_rejected=True, foreign_journal_rejected=True, public_connections=len(peers))))
    finally:
        stop.set()
        for process in processes:
            if process.poll() is None:
                process.kill()
                process.wait(5)
        server.shutdown()
        server.server_close()
        thread.join(3)
