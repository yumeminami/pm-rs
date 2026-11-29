#!/usr/bin/env python3
"""Independent WebSocket peers plus real paired engine and local control processes.

Only synthetic credentials reach numeric loopback. Decimal account expectations
are literal scenario amounts, not values produced by the Rust model.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import queue
import socket
import struct
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/debug/pm-engine"))
parser.add_argument("--crash", action="store_true")
parser.add_argument("--heartbeat", action="store_true")
parser.add_argument("--parameters", action="store_true")
parser.add_argument("--budget", action="store_true", help="Switch the retained account to cash-budget takers")
parser.add_argument("--output", type=Path)
parser.add_argument("--offline-binary", type=Path)
args = parser.parse_args()
if args.budget and args.parameters:
    parser.error("select one parameter scenario: --parameters or --budget")
engine = args.binary.resolve()
ctl = engine.with_name("pm-ctl")
repo = Path(__file__).resolve().parents[1]
condition = "0x" + "03" * 32
secrets = {k: "synthetic-reference-canary-" + k for k in
           ("api_key", "secret", "passphrase", "chainlink_api_key")}
stop = threading.Event()
peers, errors, processes = [], [], []
mode = "normal"
budget_mode = None
app_pings = control_pongs = 0
start_s = 0
ticks = {"1": "0.01", "2": "0.01"}


def stamp():
    return time.time_ns() // 1_000_000


def packet(payload, opcode=1):
    n = len(payload)
    return bytes([128 | opcode]) + (bytes([n]) if n < 126 else
            b"\x7e" + struct.pack("!H", n) if n <= 65535 else b"\x7f" + struct.pack("!Q", n)) + payload


def snapshot(token):
    bid, ask = "0.4", "0.6"
    if budget_mode and token == "1":
        bid, ask = "0.05", "0.2" if budget_mode == "limit" else "0.1"
    return dict(event_type="book", market=condition, asset_id=token, timestamp=str(stamp()),
                bids=[dict(price=bid, size="20")], asks=[dict(price=ask, size="20")],
                tick_size=ticks[token])


def reference_value(channel, second):
    if budget_mode and channel.endswith("twap"):
        return "90000"
    return str(100000 + (8 if second % 2 and not channel.endswith("twap") else 0))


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
                full_accuracy_value=reference_value(channel, t)) for t in times]
        else:
            payload.update(timestamp=now, value=1.0,
                full_accuracy_value=reference_value(channel, now // 1000))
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
            assert self.token in ("1", "2")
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
                    # Keep the original Up snapshot until the budget's latency
                    # expires; the next snapshot then supplies the improved ask.
                    if self.token and not (budget_mode == "limit" and self.token == "1"):
                        self.emit(snapshot(self.token))
                    last = time.monotonic()
                if self.path == "/ws" and len(self.seq) == 2 and time.monotonic() - last_reference >= 1:
                    for channel in self.seq:
                        self.reference(channel)
                    last_reference = time.monotonic()
                while not self.outgoing.empty():
                    payload, opcode = self.outgoing.get_nowait()
                    self.connection.sendall(packet(payload, opcode))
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


def invoke(binary, *words, ok=True):
    p = subprocess.run([str(binary), *map(str, words)], capture_output=True, text=True, timeout=15)
    assert not errors, errors
    assert (p.returncode == 0) == ok, (words, p.returncode, p.stdout, p.stderr)
    return json.loads(p.stdout) if ok else p.stderr


def wait(fn, timeout=15):
    deadline = time.monotonic() + timeout
    while True:
        assert not errors, errors
        value = fn()
        if value:
            return value
        assert time.monotonic() < deadline, "scenario deadline expired"
        time.sleep(0.025)


def peer(token=None):
    return next((p for p in reversed(peers) if not p.closed.is_set() and
                 (p.token == token if token else p.path == "/ws" and len(p.seq) == 2)), None)


server = Server(("127.0.0.1", 0), Peer)
threading.Thread(target=server.serve_forever, daemon=True).start()
try:
    with tempfile.TemporaryDirectory(prefix="pm-paired-stream-") as temporary:
        root = Path(temporary)
        journal, sock = root / "journal", root / "ctl.sock"
        credential_file = root / "credentials.json"
        credential_file.write_text(json.dumps(secrets))
        credential_file.chmod(0o600)
        start_s = stamp() // 1000
        config = json.loads((repo / "fixtures/paired/config.json").read_text())
        config["params"]["shrink_ppt"] = 10**12
        config["markets"][0].update(start_s=start_s, quote_start_s=start_s, quote_end_s=start_s + 300)
        config_file = root / "config.json"
        config_file.write_text(json.dumps(config))
        sources = dict(version=1, credentials_file=str(credential_file),
            reference=dict(version=1, endpoint=f"ws://127.0.0.1:{server.server_port}/ws", symbols=["btcusd"]),
            markets=[dict(market=1, source=dict(version=1, endpoint=f"ws://127.0.0.1:{server.server_port}/ws/market", condition_id=condition))])
        source_file = root / "sources.json"
        source_file.write_text(json.dumps(sources))
        invoke(engine, "paired-init", journal, config_file)
        session, request_count = 1, 0

        def info():
            value = invoke(ctl, "info", sock)["data"]
            clock = value["local_clock"]
            assert clock["mode"] == "sampled-local-utc" and clock["fault"] is None, clock
            assert clock["pair_uncertainty_ns"] == 50_000_000 and clock["max_anchor_age_ns"] == 30_000_000_000, clock
            assert 0 <= clock["sampled_wall_ns"] - clock["anchor_wall_ns"] <= clock["max_anchor_age_ns"], clock
            assert clock["exchange_qualified"] is False, clock
            return value

        def command(action, *words, ok=True, force_session=None):
            global request_count
            request_count += 1
            return invoke(ctl, action, sock, force_session or session, "stream-" + str(request_count), *words, ok=ok)

        def start(crash=False, parameter_crash=False):
            before = len(peers)
            env = dict(os.environ)
            if crash:
                env["PM_ENGINE_PAUSE_AT"] = "after-paired-fill-commit"
            if parameter_crash:
                env["PM_ENGINE_PAUSE_AT"] = "after-paired-parameters-commit"
            process = subprocess.Popen([str(engine), "paired-serve", str(journal), str(source_file), str(sock)],
                env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            processes.append(process)
            lines = queue.Queue()
            def read_lines():
                for line in process.stdout:
                    lines.put(line)
            threading.Thread(target=read_lines, daemon=True).start()
            wait(lambda: process.poll() is not None or len(peers) >= before + 3)
            assert process.poll() is None, process.stderr.read()
            def ready():
                v = info()
                s = v["sources"]
                return v if s and s["reference_ready"] and s["reference_link"]["online"] and all(b["book"]["snapshot_available"] and not b["fenced"] for b in s["books"]) else None
            view = wait(ready)
            assert view["paused"] and view["sources"]["runtime"]["session"] == session
            return process, lines

        # Reject public permissions and symlinks before any network/authentication.
        credential_file.chmod(0o644)
        assert "private credential file" in invoke(engine, "paired-serve", journal, source_file, sock, ok=False)
        credential_file.chmod(0o600)
        link = root / "credential-link"
        link.symlink_to(credential_file)
        sources["credentials_file"] = str(link)
        source_file.write_text(json.dumps(sources))
        assert "private credential file" in invoke(engine, "paired-serve", journal, source_file, sock, ok=False)
        sources["credentials_file"] = str(credential_file)
        source_file.write_text(json.dumps(sources))
        assert not peers
        process, lines = start(args.crash)
        command("resume", "synthetic-experiment")
        wait(lambda: sum(o["phase"] == "live" for o in info()["orders"].values()) == 2)
        peer("1").commands.put("trade")
        if args.crash:
            assert lines.get(timeout=15).strip() == "CHECKPOINT after-paired-fill-commit"
            process.kill()
            assert process.wait(6) == -9
            recovered = invoke(engine, "paired-info", journal)
            assert len(recovered["executions"]) == 1 and recovered["balances"]["exposure_cash"] == 6_000_000
            session = 2
            process, lines = start()
        else:
            last_view = [None]
            def filled_view():
                last_view[0] = info()
                return last_view[0] if len(last_view[0]["executions"]) == 1 else None
            try:
                filled = wait(filled_view)
            except AssertionError:
                print(json.dumps(last_view[0], sort_keys=True), flush=True)
                raise
            assert filled["executions"][0]["shares"] == 10_000_000
            assert filled["balances"]["exposure_cash"] == 6_000_000
            assert filled["balances"]["settled_cash"] == 10_000_000
            assert filled["valuations"][0]["spot_micros"] >= 100_000_000_000
            command("pause", "fault scenarios")
            down = peer("2")
            up = peer("1")
            # Market transport ignores close code; its existing reconnect policy is preserved.
            up.commands.put("close")
            wait(lambda: peer("1") and peer("1") is not up)
            assert peer("2") is down
            original = peer()
            original.commands.put("gap")
            wait(lambda: peer() and peer() is not original)
            wait(lambda: info()["sources"]["reference_ready"])
            assert info()["paused"] and len(info()["executions"]) == 1
            if args.heartbeat:
                wait(lambda: app_pings > 0, timeout=14)
            mode = "provider-fallback"
            peer().commands.put("gap")
            wait(lambda: info()["sources"]["reference_link"]["fault"] == "reference-provider")
            count = len([p for p in peers if p.path == "/ws"])
            time.sleep(1.2)
            assert len([p for p in peers if p.path == "/ws"]) == count, "fatal provider fault retried"
            assert not info()["sources"]["reference_link"]["online"]
            command("resume", "stale", ok=False, force_session=99)
            command("shutdown", "restart validation")
            assert process.wait(6) == 0
            mode = "normal"
            session = 2
            process, lines = start()
        assert info()["paused"] and len(info()["executions"]) == 1
        if args.parameters:
            def parameters():
                return invoke(ctl, "paired-parameters", sock)["data"]

            opening = parameters()
            assert opening["revision"] == 0
            document = opening["document"]
            document = json.loads(json.dumps(document))
            document["reference"] = "synthetic-stream-parameters-v1"
            document["profiles"][0]["base_qty_micros"] = 3_000_000
            document["profiles"][1]["base_qty_micros"] = 5_000_000
            parameter_file = root / "parameters.json"
            raw_document = json.dumps(document)
            parameter_file.write_text(raw_document)
            command("resume", "check-configuration-pause-boundary")
            command("paired-configure", opening["sha256"], parameter_file, ok=False)
            command("pause", "change effective parameters")
            request_total = info()["sources"]["control_request_count"]
            command("paired-configure", "00" * 32, parameter_file, ok=False)
            parameter_file.write_text('{"version":1,' + raw_document[1:])
            command("paired-configure", opening["sha256"], parameter_file, ok=False)
            parameter_file.write_text(raw_document)
            assert parameters() == opening
            assert info()["sources"]["control_request_count"] == request_total
            if args.crash:
                command("shutdown", "arm parameter commit checkpoint")
                assert process.wait(6) == 0
                session += 1
                process, lines = start(parameter_crash=True)
                job = subprocess.Popen([str(ctl), "paired-configure", str(sock), str(session),
                    "parameter-crash", opening["sha256"], str(parameter_file)],
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                processes.append(job)
                assert lines.get(timeout=15).strip() == "CHECKPOINT after-paired-parameters-commit"
                process.kill()
                assert process.wait(6) == -9
                assert job.wait(6) != 0  # durable commit without a success reply
                offline = args.offline_binary.resolve() if args.offline_binary else engine
                durable = invoke(offline, "paired-parameters", journal)
                assert durable["revision"] == 1 and durable["document"] == document
                session += 1
                process, lines = start()
            else:
                command("paired-configure", opening["sha256"], parameter_file)
            effective = parameters()
            assert effective["revision"] == 1 and effective["document"] == document
            assert effective["previous"] == list(bytes.fromhex(opening["sha256"]))
            assert info()["paused"] and info()["balances"]["exposure_cash"] == 6_000_000
            assert info()["balances"]["reserved_cash"] == 0
            command("resume", "verify-changed-quote-size")
            def resized():
                active = [o for o in info()["orders"].values() if o["phase"] == "live"]
                return len(active) == 2 and all(o["spec"]["qty_micros"] == 3_000_000 for o in active)
            wait(resized)
            command("pause", "lower cost limit below unresolved position")
            document["total_cost_micros"] = 3_000_000
            parameter_file.write_text(json.dumps(document))
            command("paired-configure", effective["sha256"], parameter_file)
            effective = parameters()
            assert effective["revision"] == 2
            command("paired-configure", effective["sha256"], parameter_file, ok=False)  # no change
            command("paired-configure", opening["sha256"], parameter_file, ok=False)
            command("resume", "verify-retained-exposure-limits-new-orders")
            view = info()
            assert not any(o["phase"] in ("live", "waiting") for o in view["orders"].values())
            assert view["balances"]["exposure_cash"] == 6_000_000 and len(view["executions"]) == 1
            command("shutdown", "verify effective parameter restart")
            assert process.wait(6) == 0
            before = (journal / "seg-00000000000000000001.pmj").read_bytes()
            stopped = invoke(engine, "paired-info", journal)
            refusal = invoke(engine, "paired-configure", journal, stopped["clock_ms"], effective["sha256"], parameter_file, ok=False)
            assert "normalized input after streaming session" in refusal, refusal
            assert (journal / "seg-00000000000000000001.pmj").read_bytes() == before
            session += 1
            process, lines = start()
            assert parameters() == effective and info()["paused"]
        if args.budget:
            opening = invoke(ctl, "paired-parameters", sock)["data"]
            document = json.loads(json.dumps(opening["document"]))
            document["reference"] = "synthetic-stream-budget"
            for profile in document["profiles"]:
                profile.update(shrink_ppt=0, maker_edge_ppt=10**12,
                               base_qty_micros=2_000_000, fee_rate_ppt=100_000_000_000)
            document["v3_budget_taker"] = dict(version=1, share_limits="nominal_targets",
                btc_cash_cap_micros=400_000, eth_cash_cap_micros=0, fee_rate_bound_ppt=100_000_000_000)
            parameter_file = root / "budget.json"
            parameter_file.write_text(json.dumps(document))
            command("paired-configure", opening["sha256"], parameter_file)
            effective = invoke(ctl, "paired-parameters", sock)["data"]
            assert effective["revision"] == 1 and effective["document"] == document
            command("shutdown", "restart with budget parameters and retained maker inventory")
            assert process.wait(6) == 0
            budget_mode = "limit"
            session += 1
            process, lines = start(crash=args.crash)
            assert info()["effective_parameters"] == effective
            assert info()["balances"]["exposure_cash"] == 6_000_000
            command("resume", "cash-budget-counterfactual")

            def pending_budget():
                orders = [o for o in info()["orders"].values()
                          if o["spec"]["kind"] == "waiting_take" and o["phase"] == "waiting"]
                return orders[0] if orders else None

            pending = wait(pending_budget)
            assert pending["cash_cap"] == 448_192 and pending["budget"]["cash_micros"] == 400_000
            assert pending["spec"]["qty_micros"] == 2_000_000
            time.sleep(max(0, (pending["spec"]["ready_ms"] + 50 - stamp()) / 1000))
            assert pending_budget() and len(info()["executions"]) == 1
            budget_mode = "improved"
            if args.crash:
                assert lines.get(timeout=15).strip() == "CHECKPOINT after-paired-fill-commit"
                process.kill()
                assert process.wait(6) == -9
                durable = invoke(engine, "paired-info", journal)
                assert len(durable["executions"]) == 2 and durable["balances"]["exposure_cash"] == 5_564_000
                session += 1
                process, lines = start()
            else:
                wait(lambda: len(info()["executions"]) == 2)
                command("shutdown", "verify budget fill restart")
                assert process.wait(6) == 0
                session += 1
                process, lines = start()
            budget_fill = info()["executions"][1]
            assert (budget_fill["shares"], budget_fill["cash"], budget_fill["fee"]) == (4_000_000, 400_000, 36_000)
            command("resume", "verify-consumed-take-stays-consumed")
            time.sleep(0.4)
            command("pause", "verify retained budget result")
            assert len(info()["executions"]) == 2 and info()["balances"]["reserved_cash"] == 0
        command("resume", "stale", ok=False, force_session=1)
        command("cancel-all")
        command("shutdown", "verified")
        assert process.wait(6) == 0
        offline = args.offline_binary.resolve() if args.offline_binary else engine
        recovered = invoke(offline, "paired-info", journal)
        resim = invoke(offline, "paired-resim", journal)
        assert resim.pop("resimulation_verified")
        expected = dict(recovered)
        expected.pop("resimulation_verified")
        assert resim == expected and len(recovered["executions"]) == (2 if args.budget else 1)
        raw = (journal / "seg-00000000000000000001.pmj").read_bytes()
        diagnostics = "".join(process.stderr.read() for process in processes)
        for secret in [*secrets.values(), str(credential_file), str(link)]:
            assert secret.encode() not in raw and secret not in json.dumps(recovered)
            assert secret not in diagnostics
        assert control_pongs >= 2
        report = dict(engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
            authenticated_then_subscribed=True, exact_price_input=True, one_shared_account_fill=True,
            exposure_cash=5_564_000 if args.budget else 6_000_000,
            shares=14_000_000 if args.budget else 10_000_000, restarted_paused=True, stale_session_rejected=True,
            offline_resimulation_identical=True, secret_canaries_absent=True, private_file_checked=True,
            offline_network_feature_absent=args.offline_binary is not None,
            server_ping_pongs=control_pongs, app_pings=app_pings, committed_fill_sigkill=args.crash,
            provider_failure_parked=not args.crash, sequence_gap_reconnected=not args.crash,
            opposite_book_retained=not args.crash, real_credentials_used=False, live_orders_sent=False)
        report["sampled_local_clock_checked"] = True
        if args.budget:
            assert recovered["effective_parameters"] == effective
            assert recovered["balances"]["exposure_cash"] == 5_564_000
            assert recovered["balances"]["reserved_cash"] == 0
            assert recovered["balances"]["inventories"] == [
                dict(market=1, leg="up", exposure=14_000_000, available=0, settled=0),
                dict(market=1, leg="down", exposure=0, available=0, settled=0)]
            report["budget"] = dict(cash_micros=400_000, nominal_shares_micros=2_000_000,
                actual_shares_micros=4_000_000, fee_micros=36_000, initial_hold_micros=448_192,
                post_latency_depth_required=True, prior_maker_position_retained=True,
                taken_survived_restart=True, committed_budget_fill_sigkill=args.crash,
                inventory_exposure_micros=14_000_000, reserved_cash_micros=0,
                offline_binary_sha256=hashlib.sha256(offline.read_bytes()).hexdigest(),
                effective_parameters_sha256=effective["sha256"])
        if args.parameters:
            assert recovered["effective_parameters"] == effective
            assert recovered["balances"]["exposure_cash"] == 6_000_000
            report["effective_parameters"] = dict(revision=effective["revision"],
                paused_change=True, duplicate_fields_rejected=True, stale_compare_rejected=True,
                failed_requests_not_consumed=True, offline_stream_bypass_rejected=True,
                quote_size_micros=3_000_000, lower_cost_limit_preserved_inventory=True,
                restarted_and_resimulated_identically=True, committed_parameter_sigkill=args.crash)
        print(json.dumps(report, sort_keys=True))
        if args.output:
            args.output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
finally:
    stop.set()
    for p in processes:
        if p.poll() is None:
            p.kill()
            p.wait(6)
    server.shutdown()
    server.server_close()
