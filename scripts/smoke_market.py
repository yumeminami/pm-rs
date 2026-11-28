#!/usr/bin/env python3
"""Default release market gate, with a Python-only peer and public SDK fixtures.

All connections are loopback. A FAK remains ambiguous until an exact-order
lookup confirms zero-fill cancellation; this is not a matching-engine simulator.
"""
import base64
import hashlib
import hmac
import json
import os
import subprocess
import tempfile
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer

ROOT = Path(__file__).resolve().parents[1]
ENGINE = ROOT / "target/release/pm-engine"
vectors = json.loads((ROOT / "docs/evidence/signing/session_vectors.json").read_text())
oracle = next(v for v in vectors["rows"] if v["name"] == "release_smoke")
fields = oracle["fields"]
identity = dict(protocol_version=2, chain_id=137, exchange=oracle["exchange"],
                signature_type=3, maker=fields["maker"].lower(), signer=vectors["authorizer"],
                builder=fields["builder"], metadata=fields["metadata"], wallet_signer="session_key")
credentials = json.loads((ROOT / "fixtures/discovery_auth.json").read_text())["credentials"]
credentials["address"] = identity["signer"]
deadline = time.monotonic() + 25
while not 2 <= int(time.time()) % 300 < 280:
    assert time.monotonic() < deadline, "stable market interval watchdog"
    time.sleep(0.1)
start = int(time.time()) // 300 * 300
metadata = dict(id="7", slug=f"btc-updown-5m-{start}", conditionId="0x" + "42" * 32,
                version="v1", outcomes=["Down", "Up"], outcomePrices='["0.3","0.7"]',
                clobTokenIds=["5678", "1234"], positionIds=["9999", "9998"],
                negRisk=True, orderPriceMinTickSize=0.001, orderMinSize=5,
                endDate=datetime.fromtimestamp(start + 300, timezone.utc).isoformat(),
                closedTime=None, active=True, acceptingOrders=True, enableOrderBook=True, closed=False)
counts = dict(time=0, metadata=0, post=0, delete=0, lookup=0)
errors = []


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(3)

    def log_message(self, *args):
        pass

    def reply(self, value):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def public(self):
        assert not any(k.lower().startswith("poly_") or k.lower() == "authorization" for k in self.headers)
        assert self.headers["Cache-Control"] == "no-cache, no-store"

    def authenticate(self):
        length = int(self.headers.get("Content-Length", "0"))
        assert 0 <= length <= 65536
        body = self.rfile.read(length)
        timestamp = self.headers["POLY_TIMESTAMP"]
        assert int(time.time()) + 1 <= int(timestamp) <= int(time.time()) + 4
        message = (timestamp + self.command + self.path).encode() + body
        signature = base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials["api_secret"]), message, hashlib.sha256).digest()).decode()
        assert hmac.compare_digest(signature, self.headers["POLY_SIGNATURE"])
        assert self.headers["POLY_API_KEY"] == credentials["api_key"]
        assert self.headers["POLY_PASSPHRASE"] == credentials["passphrase"]
        assert self.headers["POLY_ADDRESS"] == identity["signer"]
        return body

    def do_GET(self):
        if self.path == "/time":
            self.public(); counts["time"] += 1
            self.reply(int(time.time()) + 2)
        elif self.path == "/markets/7":
            self.public(); counts["metadata"] += 1
            self.reply(metadata)
        else:
            assert self.path == "/data/order/" + oracle["order_digest"]
            self.authenticate(); counts["lookup"] += 1
            self.reply(dict(id=oracle["order_digest"], status="CANCELED", asset_id="1234",
                            side="BUY", price="0.44", original_size="5", size_matched="0",
                            expiration="0", owner=credentials["api_key"], maker_address=identity["maker"],
                            order_type="FAK"))

    def do_POST(self):
        assert self.path == "/order"
        envelope = json.loads(self.authenticate())
        expected = dict(fields, signature=oracle["signature"], salt=int(fields["salt"]),
                        side="BUY", maker=fields["maker"].lower(), signer=fields["signer"].lower(), expiration="0")
        # Expiration and orderType are outside the signed struct. Every signed
        # field and all 480 wrapper bytes match the existing official SDK vector.
        assert envelope["order"] == expected and envelope["orderType"] == "FAK"
        assert envelope["owner"] == credentials["api_key"]
        counts["post"] += 1
        self.reply(dict(success=True, orderID=oracle["order_digest"], status="DELAYED"))

    def do_DELETE(self):
        raise AssertionError("a confirmed terminal FAK must not be canceled again")


class Server(ThreadingHTTPServer):
    def server_bind(self):
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address

    def handle_error(self, request, client_address):
        errors.append("peer assertion failed")


with tempfile.TemporaryDirectory(prefix="pm-market-release-") as temporary:
    work = Path(temporary)
    server = Server(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        origin = f"http://127.0.0.1:{server.server_port}"
        key_dir = work / "keys"; key_dir.mkdir(mode=0o700)
        key = key_dir / "pm-signing-key"
        api = work / "api.json"

        def restore():
            key.write_text(vectors["private_key"]); key.chmod(0o600)
            api.write_text(json.dumps(credentials)); api.chmod(0o600)

        restore()
        (work / "identity.json").write_text(json.dumps(identity))
        (work / "clob.json").write_text(json.dumps(dict(endpoint=origin, credentials_file="api.json")))
        (work / "source.json").write_text(json.dumps(dict(endpoint=origin, market_id="7", outcome="Up")))
        env = dict(os.environ, CREDENTIALS_DIRECTORY=str(key_dir), PM_ENGINE_PAUSE_AT="after-market-read")

        def run(command, *args, reject=False):
            output = subprocess.run([str(ENGINE), command, str(work / "account"), *map(str, args)],
                                    capture_output=True, text=True, timeout=10, env=env)
            assert not errors
            if reject:
                assert output.returncode != 0 and "LocalPolicy" in output.stderr, output.stderr
                return
            assert output.returncode == 0, output.stderr
            return json.loads(output.stdout)

        run("init-clob", "10000000", "1234", work / "identity.json", work / "clob.json")
        key.unlink(); api.unlink()
        checked = run("check-market", work / "source.json")
        assert checked["market"]["gate"] == "Checked" and not checked["live_placement_qualified"]
        restore(); key.unlink()
        order = json.loads((ROOT / "examples/loopback-buy.json").read_text())
        order.update(order_type="FAK", expiration=0, price="0.4401")
        (work / "input.json").write_text(json.dumps(order))
        run("place-clob", work / "clob.json", work / "input.json", reject=True)
        rejected = run("info")
        assert rejected["market"]["state"]["last_order"]["reason"] == "Tick" and not rejected["orders"]
        restore(); order["price"] = "0.44"
        (work / "input.json").write_text(json.dumps(order))
        placed = run("place-clob", work / "clob.json", work / "input.json")
        assert placed["orders"][0]["hash"] == oracle["order_digest"]
        assert placed["orders"][0]["state"] == "Unknown" and counts["post"] == 1
        key.unlink(); metadata["closed"] = True
        assert run("check-market", work / "source.json")["market"]["gate"] == "Held"
        # Unknown orders require exact-order recovery before cancellation.
        # The FAK never rests: lookup confirms its unmatched terminal state.
        recovered = run("recover-clob", work / "clob.json")
        assert recovered["orders"][0]["state"] == "Canceled"
        canceled = run("cancel-clob", work / "clob.json", "1")
        assert canceled["orders"][0]["state"] == "Canceled"
        metadata["closed"] = False
        final = run("check-market", work / "source.json")
        assert final["market"]["gate"] == "Held" and final["market"]["state"]["closed_seen"]
        assert final["cash_micros"] == 10000000 and final["inventory_micros"] == 0
        api.unlink()
        for name in ("clob.json", "identity.json", "source.json"):
            (work / name).unlink()
        server.shutdown(); server.server_close(); worker.join(timeout=3)
        assert not worker.is_alive() and run("info") == final and not errors
        objects = list((work / "account/evidence").glob("*.bin"))
        assert len(objects) == 2
        for obj in objects:
            assert hashlib.sha256(obj.read_bytes()).hexdigest() == obj.stem
        journal = (work / "account/seg-00000000000000000001.pmj").read_bytes()
        for secret in [*credentials.values(), vectors["private_key"], oracle["signature"], oracle["inner_signature"]]:
            if secret == identity["signer"]:
                continue  # Public authorizer belongs in the account identity.
            assert secret.encode() not in journal and secret.removeprefix("0x").encode() not in journal
        assert counts == dict(time=7, metadata=5, post=1, delete=0, lookup=1), counts
        print(json.dumps(dict(default_release=True, binary_sha256=hashlib.sha256(ENGINE.read_bytes()).hexdigest(),
                              public_reads_without_credentials=True, keyless_policy_rejection=True,
                              official_sdk_signed_fields_and_session_wrapper_verified=True,
                              python_hmac_verified=True, corrected_timestamps=True, counts=counts,
                              keyless_recovery_after_closure=True, terminal_cancel_noop=True, closure_latched=True,
                              raw_objects_verified=len(objects), offline_replay_identical=True,
                              credential_canaries_absent=True, fault_hook_ignored=True,
                              live_orders=0, cash_micros=10000000)))
    finally:
        server.shutdown(); server.server_close(); worker.join(timeout=3)
