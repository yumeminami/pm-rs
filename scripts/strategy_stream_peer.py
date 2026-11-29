"""Loopback reference/book protocol peer for continuous strategy integration tests.

Protocol messages and source faults are independent of Rust's policy/account.
Only synthetic reference credentials are accepted. Threads are bounded/stopped
by the caller; no external connection is made.
"""
import base64
import hashlib
import json
import queue
import socket
import struct
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

stop = threading.Event()
peers, errors = [], []
mode = "normal"
app_pings = control_pongs = 0
start_s = 0
condition = "0x" + "03" * 32
tokens, ticks, enabled = [], {}, {}
conditions = {}
secrets = {k: "synthetic-stream-" + k for k in ("api_key", "secret", "passphrase", "chainlink_api_key")}

def stamp():
    return time.time_ns() // 1_000_000


def packet(payload, opcode=1):
    n = len(payload)
    return bytes([128 | opcode]) + (bytes([n]) if n < 126 else
            b"\x7e" + struct.pack("!H", n) if n <= 65535 else b"\x7f" + struct.pack("!Q", n)) + payload


def snapshot(token):
    return dict(event_type="book", market=conditions.get(token, condition), asset_id=token, timestamp=str(stamp()),
                bids=[dict(price="0.4", size="20")], asks=[dict(price="0.6", size="20")],
                tick_size=ticks[token])


class Peer(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def emit(self, value, opcode=1):
        self.outgoing.put((value if isinstance(value, bytes) else
                          json.dumps(value, separators=(",", ":")).encode(), opcode))

    def reference(self, channel, initial=False, skip=0):
        self.seq[channel] = self.seq.get(channel, 0) + 1 + skip
        now = stamp()
        payload = dict(symbol="btcusd", source="chainlink")
        if channel.endswith("twap"):
            payload["window_seconds"] = 60
        if initial:
            times = [start_s] if channel.endswith("twap") else range(now // 1000 - 25, now // 1000 + 1)
            # Approximate number is deliberately wrong; only the exact decimal
            # must drive model input. The spot series has nonzero variance.
            payload["data"] = [dict(timestamp=t * 1000, value=1.0,
                full_accuracy_value=str(100000 + (8 if t % 2 and not channel.endswith("twap") else 0))) for t in times]
        else:
            payload.update(timestamp=now, value=1.0,
                full_accuracy_value=str(100000 + (8 if now // 1000 % 2 and not channel.endswith("twap") else 0)))
        value = dict(v=1, channel=channel, seq=self.seq[channel], ts=now, payload=payload)
        if initial:
            value["snapshot"] = True
        self.emit(value)

    def text(self, payload):
        global app_pings
        if self.path == "/ws/market":
            if payload == b"PING":
                assert self.token
                self.emit(b"PONG")
                return
            value = json.loads(payload)
            assert self.token is None and value.get("type") == "market"
            assert set(value) == {"type", "assets_ids"} and len(value["assets_ids"]) == 1
            self.token = value["assets_ids"][0]
            assert self.token in tokens
            if enabled.get(self.token, True):
                self.emit(snapshot(self.token))
            return
        value = json.loads(payload)
        if not self.authed:
            assert value == dict(op="auth", rid="pm-reference-auth",
                auth=dict(apiKey=secrets["api_key"], secret=secrets["secret"], passphrase=secrets["passphrase"]),
                chainlink_api_key=secrets["chainlink_api_key"])
            self.authed = True
            self.emit(dict(op="authed", rid=value["rid"], ignored=secrets["secret"]))
            self.emit(b"reference-peer-ping", 9)
        elif value["op"] == "subscribe":
            assert self.ack_sent, "subscription preceded authentication acknowledgement"
            assert len(value["subscriptions"]) == 1
            sub = value["subscriptions"][0]
            channel = sub["channel"]
            assert channel in ("price.crypto", "price.crypto.twap") and channel not in self.seq
            expected = dict(symbol="btcusd", provider="chainlink")
            if channel.endswith("twap"):
                expected["window_seconds"] = 60
            assert sub["filter"] == expected
            self.emit(dict(op="subscribed", rid=value["rid"], channel=channel,
                           provider="pyth" if mode == "provider-fallback" else "chainlink"))
            self.reference(channel, True)
        elif value["op"] == "ping":
            app_pings += 1
            self.emit(dict(op="pong", rid=value["rid"], ignored=secrets["passphrase"]))
        else:
            raise AssertionError("unexpected client operation")

    def do_GET(self):
        global control_pongs
        self.close_connection = True
        self.outgoing, self.commands = queue.Queue(), queue.Queue()
        self.closed = threading.Event()
        self.token, self.authed, self.ack_sent, self.seq = None, False, False, {}
        try:
            assert self.path in ("/ws", "/ws/market")
            assert not self.headers.get("Authorization") and not any(k.lower().startswith("poly_") for k in self.headers)
            key = self.headers["Sec-WebSocket-Key"]
            assert len(base64.b64decode(key)) == 16
            accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.wfile.flush()
            peers.append(self)
            self.connection.settimeout(0.02)
            pending, last, last_reference = bytearray(), 0.0, time.monotonic()
            while not stop.is_set():
                while not self.commands.empty():
                    command = self.commands.get_nowait()
                    if command == "close":
                        self.emit(struct.pack("!H", 4003), 8)
                    elif command == "gap":
                        self.reference("price.crypto", skip=1)
                    elif command == "trade":
                        # Generate source time on the same peer thread as the
                        # snapshots, so the fixture itself cannot reorder time.
                        self.emit(dict(event_type="last_trade_price", market=condition, asset_id=self.token,
                            timestamp=str(stamp()), price="0.4", side="SELL", size="25"))
                if time.monotonic() - last >= 0.3:
                    if self.token and enabled.get(self.token, True):
                        self.emit(snapshot(self.token))
                    last = time.monotonic()
                if self.path == "/ws" and len(self.seq) == 2 and time.monotonic() - last_reference >= 1:
                    for channel in self.seq:
                        self.reference(channel)
                    last_reference = time.monotonic()
                while not self.outgoing.empty():
                    payload, opcode = self.outgoing.get_nowait()
                    # A bounded recorder may apply TCP backpressure while draining
                    # its queue. The short polling timeout is not a write deadline.
                    self.connection.settimeout(3)
                    try:
                        self.connection.sendall(packet(payload, opcode))
                    finally:
                        self.connection.settimeout(0.02)
                    if b'"op":"authed"' in payload:
                        self.ack_sent = True
                    if opcode == 8:
                        return
                try:
                    block = self.connection.recv(8192)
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
                    opcode = first & 15
                    if opcode == 1:
                        self.text(body)
                    elif opcode == 10:
                        assert body == b"reference-peer-ping"
                        control_pongs += 1
                    elif opcode == 8:
                        return
                    else:
                        raise AssertionError("unexpected client opcode")
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as error:
            errors.append(repr(error))
        finally:
            self.closed.set()


class Server(ThreadingHTTPServer):
    daemon_threads = True
