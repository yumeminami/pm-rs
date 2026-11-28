#!/usr/bin/env python3
"""Default release smoke with public fixture keys and independent HTTP peers.

Build pm-engine and pm-mock-exchange with --release (without fault-injection).
This script never connects to a live venue and needs Python stdlib only.
"""
import base64
import hashlib
import hmac
import json
import os
import selectors
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
ENGINE = ROOT / "target/release/pm-engine"
MOCK = ROOT / "target/release/pm-mock-exchange"
vectors = json.loads((ROOT / "docs/evidence/signing/identity_vectors.json").read_text())
vector = next(v for v in vectors["orders"] if v["name"] == "ordinary_neg_buy")
identity = dict(protocol_version=2, chain_id=137, exchange=vector["exchange"],
                signature_type=3, maker=vector["fields"]["maker"].lower(),
                signer=vectors["authorizer"], builder=vector["fields"]["builder"],
                metadata=vector["fields"]["metadata"])
wallet, eoa = identity["maker"], identity["signer"]
credentials = json.loads((ROOT / "fixtures/discovery_auth.json").read_text())["credentials"]
credentials["address"] = eoa

with tempfile.TemporaryDirectory(prefix="pm-rs-account-smoke-") as directory:
    work = Path(directory)
    venue = subprocess.Popen([str(MOCK), "--bind", "127.0.0.1:0", "--state", str(work / "state"),
        "--log", str(work / "venue-log"), "--init", "--fill-during-cancel", "--exchange", identity["exchange"]],
        stdout=subprocess.PIPE, text=True)
    servers = []
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(venue.stdout, selectors.EVENT_READ)
            assert selector.select(5), "mock readiness timeout"
        address = venue.stdout.readline().strip()
        assert address.startswith("127.0.0.1:")
        key_dir = work / "signing-credentials"
        key_dir.mkdir(mode=0o700)
        key_file = key_dir / "pm-signing-key"
        key_file.write_text(vectors["private_key"] + "\n")
        key_file.chmod(0o600)
        env = dict(os.environ, CREDENTIALS_DIRECTORY=str(key_dir), PM_ENGINE_PAUSE_AT="after-prepared-commit")

        def run(action, *args):
            command = [str(ENGINE), action, str(work / "journal")]
            if action in ("place", "cancel", "recover"):
                command.append(address)
            reply = subprocess.run(command + list(args), capture_output=True, text=True,
                check=True, timeout=10, env=env)
            return json.loads(reply.stdout)

        account_file = work / "identity.json"
        account_file.write_text(json.dumps(identity))
        opened = run("init-account", "10000000", "1234", str(account_file))
        assert opened["account"] == identity and opened["accounting_version"] == 3
        order = json.loads((ROOT / "examples/loopback-buy.json").read_text())
        order["cash_fee_cap"] = 100000
        (work / "input.json").write_text(json.dumps(order))
        run("place", str(work / "input.json"))
        key_file.unlink()
        account_file.unlink()
        run("recover")
        progress = run("cancel", "1")
        order_hash = progress["orders"][0]["hash"]
        reading = json.loads((ROOT / "fixtures/ctf_v2_receipts.json").read_text())["buy"]["readings"][0]
        receipt = json.loads(reading["receipt"])
        for log in receipt["result"]["logs"]:
            log["address"] = identity["exchange"]
            log["topics"][1] = order_hash
            log["topics"][2] = "0x" + "00" * 12 + wallet[2:]
            data = bytearray.fromhex(log["data"][2:])
            data[160:192] = bytes.fromhex(identity["builder"][2:])
            data[192:224] = bytes.fromhex(identity["metadata"][2:])
            log["data"] = "0x" + data.hex()
        reading["receipt"] = json.dumps(receipt)
        counts = dict(auth=0, rpc=0)
        counts_lock = threading.Lock()

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def send(self, status, body):
                body = body.encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                parsed = urlsplit(self.path)
                timestamp = self.headers.get("POLY_TIMESTAMP", "")
                expected = base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials["api_secret"]),
                    (timestamp + "GET/data/trades").encode(), hashlib.sha256).digest()).decode()
                valid = (hmac.compare_digest(self.headers.get("POLY_SIGNATURE", ""), expected)
                    and self.headers.get("POLY_API_KEY") == credentials["api_key"]
                    and self.headers.get("POLY_PASSPHRASE") == credentials["passphrase"]
                    and self.headers.get("POLY_ADDRESS") == eoa
                    and parsed.path == "/data/trades"
                    and parse_qs(parsed.query) == dict(maker_address=[wallet], asset_id=["1234"], next_cursor=["MA=="]))
                if not valid:
                    self.send(401, "authentication failed")
                    return
                with counts_lock:
                    counts["auth"] += 1
                row = dict(id="python-smoke-trade", taker_order_id=order_hash, asset_id="1234", side="BUY",
                    size="5", price="0.4", status="CONFIRMED", match_time="1700000000", owner=credentials["api_key"],
                    maker_address=wallet, trader_side="TAKER", transaction_hash="0x" + "33" * 32,
                    maker_orders=[], unknown_secret=credentials)
                self.send(200, json.dumps(dict(limit=100, count=1, next_cursor="LTE=", data=[row])))

            def do_POST(self):
                value = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                field = {1: "chain", 2: "receipt", 3: "finalized", 4: "canonical"}[value["id"]]
                with counts_lock:
                    counts["rpc"] += 1
                self.send(200, reading[field])

        def start_server():
            server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            servers.append((server, worker))
            return "http://127.0.0.1:" + str(server.server_port)

        origin, rpc_a, rpc_b = start_server(), start_server(), start_server()
        secret = work / "api-credentials.json"
        secret.write_text(json.dumps(credentials))
        secret.chmod(0o600)
        (work / "clob.json").write_text(json.dumps(dict(endpoint=origin + "/", credentials_file=secret.name)))
        (work / "rpc.json").write_text(json.dumps(dict(providers=[rpc_a + "/rpc", rpc_b + "/rpc"])))
        args = ("1", str(work / "clob.json"), str(work / "rpc.json"))
        booked = run("sync-trades", *args)
        assert (booked["cash_micros"], booked["inventory_micros"], booked["cash_fees_micros"]) == (7970000, 5000000, 30000)
        assert booked["account"] == identity and not booked["alarm"] and not booked["financial_pending"]
        assert run("sync-trades", *args) == booked and counts == dict(auth=2, rpc=8)
        secret.unlink()
        for server, worker in servers:
            server.shutdown()
            server.server_close()
            worker.join(timeout=3)
        servers.clear()
        assert run("info") == booked
        segment = (work / "journal/seg-00000000000000000001.pmj").read_bytes()
        canaries = [credentials[f] for f in ("api_key", "api_secret", "passphrase")]
        canaries += [vectors["private_key"][2:], str(key_dir)]
        assert all(value.encode() not in segment and value.encode().hex().encode() not in segment for value in canaries)
        posts = sum(line.startswith("ATTEMPT\tPOST\t/order\t") for line in (work / "venue-log").read_text().splitlines())
        assert posts == 1
        print(json.dumps(dict(accounting_version=3, signature_type=3, exchange="neg-risk", default_release=True,
            python_hmac_verified=True, auth_reads=counts["auth"], rpc_reads=counts["rpc"], cash_micros=7970000,
            inventory_micros=5000000, fees_micros=30000, posts=posts, offline_replay_identical=True,
            signing_key_removed_before_recovery=True, credential_canaries_absent=True, fault_hook_ignored=True)))
    finally:
        for server, worker in servers:
            server.shutdown()
            server.server_close()
            worker.join(timeout=3)
        venue.kill()
        venue.wait(timeout=5)
