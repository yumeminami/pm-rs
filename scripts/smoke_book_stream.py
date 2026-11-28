#!/usr/bin/env python3
"""Independent public WebSocket + real engine/control process oracle; no keys/orders."""
import argparse
import base64
import hashlib
import json
import os
import queue
import select
import socket
import struct
import subprocess
import tempfile
import threading
import time
from decimal import Decimal
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path)
parser.add_argument("--crash-and-overflow", action="store_true")
parser.add_argument("--heartbeat-timeout", action="store_true")
parser.add_argument("--proxy-route", action="store_true")
args = parser.parse_args()
repo = Path(__file__).resolve().parents[1]
engine = args.binary.resolve() if args.binary else repo / "target/release/pm-engine"
ctl = engine.with_name("pm-ctl")
condition = "0x" + "03" * 32
permit_snapshot = threading.Event()
permit_snapshot.set()
permit_pong = threading.Event()
permit_pong.set()
stopping = threading.Event()
errors, peers, processes = [], [], []
counts = dict(connections=0, subscriptions=0, pings=0, control_pongs=0, texts_sent=0)
mutex = threading.Lock()
proxy_phase = "refuse"
proxy_stalled, proxy_closed = threading.Event(), threading.Event()


def snapshot(timestamp=1000, bids=None, asks=None):
    return dict(event_type="book", market=condition, asset_id="1234", timestamp=str(timestamp),
                bids=bids if bids is not None else [dict(price="0.42", size="1.250001")],
                asks=asks if asks is not None else [dict(price="0.46", size="5")],
                hash="opaque-server-hash", unknown=dict(capture_canary="public-extra-field"))


def changes(timestamp, values, bid, ask):
    return dict(event_type="price_change", market=condition, timestamp=str(timestamp),
                price_changes=[dict(asset_id="1234", price=p, size=q, side=s,
                                    best_bid=bid, best_ask=ask) for s, p, q in values])


def packet(payload, opcode=1, fin=True):
    head = bytes([(128 if fin else 0) | opcode])
    n = len(payload)
    if n < 126:
        return head + bytes([n]) + payload
    if n <= 65535:
        return head + bytes([126]) + struct.pack("!H", n) + payload
    return head + bytes([127]) + struct.pack("!Q", n) + payload


class Peer(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def emit(self, payload, opcode=1, fin=True):
        if not isinstance(payload, bytes):
            payload = json.dumps(payload, separators=(",", ":")).encode()
        self.outgoing.put((payload, opcode, fin))

    def do_GET(self):
        self.close_connection = True
        self.outgoing = queue.Queue()
        self.subscribed = threading.Event()
        self.closed = threading.Event()
        try:
            assert self.path == "/ws/market"
            assert self.headers["Upgrade"].lower() == "websocket"
            assert self.headers["Connection"].lower() == "upgrade"
            assert self.headers["Sec-WebSocket-Version"] == "13"
            assert not self.headers.get("Authorization")
            assert not any(k.lower().startswith("poly_") for k in self.headers)
            key = self.headers["Sec-WebSocket-Key"]
            assert len(base64.b64decode(key)) == 16
            accept = base64.b64encode(hashlib.sha1(
                (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.wfile.flush()
            with mutex:
                counts["connections"] += 1
                self.number = counts["connections"]
                peers.append(self)
            self.connection.settimeout(0.05)
            pending = bytearray()
            while not stopping.is_set():
                for _ in range(64):
                    try:
                        payload, opcode, fin = self.outgoing.get_nowait()
                    except queue.Empty:
                        break
                    self.connection.sendall(packet(payload, opcode, fin))
                    if opcode == 1:
                        counts["texts_sent"] += 1
                try:
                    block = self.connection.recv(65536)
                    if not block:
                        break
                    pending.extend(block)
                except socket.timeout:
                    continue
                while len(pending) >= 2:
                    first, second = pending[0], pending[1]
                    assert first & 128 and not first & 112
                    assert second & 128, "every client frame must be masked"
                    length, offset = second & 127, 2
                    if length in (126, 127):
                        width = 2 if length == 126 else 8
                        if len(pending) < 2 + width:
                            break
                        length = int.from_bytes(pending[2:2 + width], "big")
                        offset += width
                    assert length <= 4096
                    if len(pending) < offset + 4 + length:
                        break
                    mask = pending[offset:offset + 4]
                    payload = bytes(v ^ mask[i % 4] for i, v in
                                    enumerate(pending[offset + 4:offset + 4 + length]))
                    del pending[:offset + 4 + length]
                    opcode = first & 15
                    if opcode == 1:
                        if payload == b"PING":
                            assert self.subscribed.is_set()
                            counts["pings"] += 1
                            if permit_pong.is_set():
                                self.emit(b"PONG")
                        else:
                            assert not self.subscribed.is_set()
                            assert json.loads(payload) == dict(type="market", assets_ids=["1234"])
                            self.subscribed.set()
                            counts["subscriptions"] += 1
                            self.emit(b"peer-check", opcode=9)
                            if permit_snapshot.is_set():
                                self.emit(snapshot())
                    elif opcode == 10:
                        assert payload == b"peer-check"
                        counts["control_pongs"] += 1
                    elif opcode == 8:
                        return
                    else:
                        raise AssertionError(("client opcode", opcode))
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as error:
            errors.append(repr(error))
        finally:
            self.closed.set()


class Server(ThreadingHTTPServer):
    daemon_threads = True


class Proxy(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_CONNECT(self):
        self.close_connection = True
        try:
            assert self.path == f"127.0.0.1:{server.server_port}"
            assert self.headers["Host"] == self.path
            assert not self.headers.get("Proxy-Authorization")
            if proxy_phase == "refuse":
                self.send_response(407)
                self.end_headers()
                return
            if proxy_phase == "stall":
                self.connection.settimeout(5)
                proxy_stalled.set()
                try:
                    tail = self.connection.recv(1)
                except ConnectionResetError:
                    tail = b""
                assert tail == b"", "timed-out CONNECT must close its socket"
                proxy_closed.set()
                return
            with socket.create_connection(("127.0.0.1", server.server_port), timeout=2) as remote:
                self.send_response(200)
                self.end_headers()
                self.wfile.flush()
                self.connection.settimeout(2)
                while not stopping.is_set():
                    readable, _, _ = select.select([self.connection, remote], [], [], 0.1)
                    for source in readable:
                        block = source.recv(16384)
                        if not block:
                            return
                        target = remote if source is self.connection else self.connection
                        target.sendall(block)
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as error:
            errors.append(repr(error))


def invoke(binary, *arguments, ok=True):
    p = subprocess.run([str(binary), *map(str, arguments)], capture_output=True, text=True, timeout=15)
    assert not errors, errors
    assert (p.returncode == 0) == ok, (arguments, p.stderr, p.stdout)
    return json.loads(p.stdout) if ok else p.stderr


def peer_after(number):
    deadline = time.monotonic() + 10
    while True:
        assert not errors, errors
        with mutex:
            candidates = [p for p in peers if p.number >= number and p.subscribed.is_set()]
        if candidates:
            return candidates[-1]
        assert time.monotonic() < deadline, ("missing connection", number, counts)
        time.sleep(0.025)


def expected_hash(timestamp, bids, asks):
    def levels(values):
        return sorted([[int(Decimal(v["price"]) * 10000), int(Decimal(v["size"]) * 1000000)]
                       for v in values])
    canonical = [timestamp, levels(bids), levels(asks)]
    return list(hashlib.sha256(json.dumps(canonical, separators=(",", ":")).encode()).digest())


with tempfile.TemporaryDirectory(prefix="pm-book-") as directory:
    root = Path(directory)
    root.chmod(0o700)
    journal, config, sock = root / "journal", root / "service.json", root / "ctl.sock"
    server = Server(("127.0.0.1", 0), Peer)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    proxy = Server(("127.0.0.1", 0), Proxy) if args.proxy_route else None
    if proxy:
        threading.Thread(target=proxy.serve_forever, daemon=True).start()
    source = dict(version=1, endpoint=f"ws://127.0.0.1:{server.server_port}/ws/market",
                  condition_id=condition)
    if proxy:
        source["proxy"] = f"http://127.0.0.1:{proxy.server_port}"
    service_config = dict(version=1, socket="ctl.sock", poll_ms=100,
                          transport=dict(kind="mock", address="127.0.0.1:9"), book_feed=source)
    config.write_text(json.dumps(service_config))
    session = 1

    def start(fault=False):
        env = dict(os.environ)
        if fault:
            env["PM_ENGINE_PAUSE_AT"] = "after-book-frame-commit"
        p = subprocess.Popen([str(engine), "serve", str(journal), str(config)],
                             env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        processes.append(p)
        lines = queue.Queue()

        def consume():
            for line in p.stdout:
                lines.put(line)
            lines.put(None)

        threading.Thread(target=consume, daemon=True).start()
        line = lines.get(timeout=10)
        assert line, p.stderr.read()
        ready = json.loads(line)
        assert ready["event"] == "ready" and ready["runtime"]["session"] == session, ready
        return p, lines

    def info():
        return invoke(ctl, "info", sock)["data"]

    def wait(predicate, seconds=15):
        deadline = time.monotonic() + seconds
        while True:
            v = info()
            if predicate(v):
                return v
            assert time.monotonic() < deadline, v
            time.sleep(0.025)

    def book(v):
        return v["book_feed"]["historical"]["book"]

    def command(action, argument):
        return invoke(ctl, action, sock, session, "book-" + action, argument)["data"]

    try:
        invoke(engine, "init", journal, 10_000_000, "1234")
        service, lines = start(args.crash_and_overflow)
        if proxy:
            wait(lambda v: v["book_stream"]["connection"]["fault"] == "stream-proxy-refused")
            assert counts["connections"] == 0
            proxy_phase = "stall"
            assert proxy_stalled.wait(10)
            assert proxy_closed.wait(5)
            proxy_phase = "forward"
        peer = peer_after(1)
        if args.crash_and_overflow:
            assert lines.get(timeout=10).strip() == "CHECKPOINT after-book-frame-commit"
            for i in range(200):
                peer.emit(changes(1001 + i, [("BUY", "0.42", str(i + 2))], "0.42", "0.46"))
            assert peer.closed.wait(5), "full reader queue must close the connection"
            assert counts["connections"] == 1, "must publish gap before reconnecting"
            service.kill()
            assert service.wait(5) == -9
            durable = invoke(engine, "info", journal)
            assert book(durable)["best_bid"]["size_micros"] == 1_250_001
            assert "book_stream" not in durable
            session = 2
            service, lines = start()
            peer = peer_after(2)
        state = wait(lambda v: v["book_stream"]["live"])
        assert book(state)["book_sha256"] == expected_hash(1000, snapshot()["bids"], snapshot()["asks"])
        assert state["runtime"]["paused"] and state["orders"] == []
        started = time.monotonic()
        command("pause", "public stream test")
        assert time.monotonic() - started < 1

        state = wait(lambda v: not v["book_stream"]["live"])
        assert book(state)["snapshot_available"] and state["book_stream"]["connection"]["online"]
        before = book(state)["book_sequence"]
        peer.emit(dict(event_type="last_trade_price", market=condition, asset_id="1234",
                       timestamp="1001", price="0.44", size="1", side="BUY"))
        state = wait(lambda v: book(v)["last_trade_pips"] == 4400)
        assert not state["book_stream"]["live"] and book(state)["book_sequence"] == before

        peer.emit(changes(1001, [("BUY", "0.43", "2.000001")], "0.43", "0.46"))
        state = wait(lambda v: book(v)["best_bid"] and book(v)["best_bid"]["price_pips"] == 4300)
        assert book(state)["best_bid"]["size_micros"] == 2_000_001
        assert book(state)["book_sha256"] == expected_hash(1001,
            [dict(price="0.42", size="1.250001"), dict(price="0.43", size="2.000001")], snapshot()["asks"])
        text = json.dumps(changes(1002, [("BUY", "0.43", "0"), ("BUY", "0.42", "0")], "0", "0.46")).encode()
        half = len(text) // 2
        peer.emit(text[:half], fin=False)
        peer.emit(text[half:], opcode=0)
        wait(lambda v: book(v)["best_bid"] is None and book(v)["snapshot_available"])

        permit_snapshot.clear()
        number = peer.number + 1
        bad = snapshot(1003)
        bad["bids"][0]["price"] = "0.50"
        peer.emit(bad)
        peer = peer_after(number)
        state = wait(lambda v: book(v)["generation"] == v["book_stream"]["connection"]["generation"]
                     and book(v)["connected"]
                     and not book(v)["snapshot_available"])
        assert not state["book_stream"]["live"] and book(state)["best_bid"] is None
        peer.emit(snapshot(2000))
        wait(lambda v: v["book_stream"]["live"])

        number = peer.number + 1
        peer.emit(b"x" * (128 * 1024 + 1))
        peer = peer_after(number)
        wait(lambda v: not book(v)["snapshot_available"] and not v["book_stream"]["live"])
        peer.emit(snapshot(3000, [], []))
        state = wait(lambda v: v["book_stream"]["live"])
        assert book(state)["best_bid"] is None and book(state)["best_ask"] is None
        assert book(state)["book_sha256"] == expected_hash(3000, [], [])
        deadline = time.monotonic() + 13
        while counts["pings"] == 0 or counts["control_pongs"] == 0:
            assert time.monotonic() < deadline, counts
            assert not errors, errors
            time.sleep(0.05)
        peer.emit(snapshot(3001, [], []))
        state = wait(lambda v: v["book_stream"]["live"])
        assert state["cash_micros"] == 10_000_000 and state["orders"] == []
        final_timestamp = 3001
        if args.heartbeat_timeout:
            permit_pong.clear()
            number = peer.number + 1
            deadline = time.monotonic() + 24
            while not peer.closed.wait(0.2):
                assert time.monotonic() < deadline, "market data cannot substitute for PONG"
                final_timestamp += 1
                peer.emit(snapshot(final_timestamp, [], []))
            peer = peer_after(number)
            state = wait(lambda v: book(v)["generation"] == v["book_stream"]["connection"]["generation"]
                         and book(v)["connected"]
                         and not book(v)["snapshot_available"])
            assert not state["book_stream"]["live"]
            permit_pong.set()
            final_timestamp += 1
            peer.emit(snapshot(final_timestamp, [], []))
            wait(lambda v: v["book_stream"]["live"])
        command("shutdown", "stream complete")
        assert service.wait(6) == 0
        offline = invoke(engine, "info", journal)
        assert "book_stream" not in offline
        assert book(offline)["book_sha256"] == expected_hash(final_timestamp, [], [])
        raw = b"".join(p.read_bytes() for p in journal.rglob("*") if p.is_file())
        assert b"public-extra-field" in raw and b"invalid-market-message" in raw
        if args.heartbeat_timeout:
            assert b"stream-pong-timeout" in raw
        service_config.pop("book_feed")
        config.write_text(json.dumps(service_config))
        assert "enrolled account requires book feed configuration" in invoke(engine, "serve", journal, config, ok=False)
        stopping.set()
        server.shutdown()
        server.server_close()
        thread.join(3)
        assert invoke(engine, "info", journal) == offline
        assert not errors, errors
        print(json.dumps(dict(live=False, crash_and_overflow=args.crash_and_overflow,
            engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(), counts=counts,
            exact_book_digest=True, fragmented_message=True, invalid_input_resnapshot=True,
            oversized_frame_reconnected=True, ping_pong=True, offline_replay_identical=True,
            stale_book_not_refreshed_by_trade=True, heartbeat_timeout=args.heartbeat_timeout,
            proxy_refusal_timeout_and_tunnel=args.proxy_route,
            source_removal_refused=True, cash_micros=10_000_000, orders=0), indent=2))
    finally:
        stopping.set()
        for p in reversed(processes):
            if p.poll() is None:
                p.kill()
            p.wait(5)
        server.shutdown()
        server.server_close()
        thread.join(3)
        if proxy:
            proxy.shutdown()
            proxy.server_close()
