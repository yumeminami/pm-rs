#!/usr/bin/env python3
"""Independent authenticated maker-only requests, recovery and version checks.

Only loopback HTTP and public fixture keys. The peer checks exact SDK order
fields and HMAC, and distinguishes resting, crossed and lost-reply submissions.
--crash requires a fault-injection binary; all other cases also run on release.
"""
import argparse
import base64
import hashlib
import hmac
import json
import os
import selectors
import socket
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer

parser = argparse.ArgumentParser()
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--legacy-binary", type=Path)
parser.add_argument("--mode", choices=("eoa", "owner", "session"), default="eoa")
parser.add_argument("--crash", action="store_true")
parser.add_argument("--output", type=Path)
args = parser.parse_args()
root = Path(__file__).resolve().parents[1]
engine = args.binary.resolve()
legacy = args.legacy_binary.resolve() if args.legacy_binary else None
vectors = json.loads((root / "docs/evidence/signing/v3_vectors.json").read_text())
row = next(r for r in vectors["rows"] if r["mode"] == args.mode and r["kind"] == "smoke" and r["fields"]["side"] == 0)
fields = row["fields"]
identity = dict(protocol_version=3, chain_id=137, exchange=row["exchange"],
                signature_type=fields["signatureType"], maker=fields["maker"],
                signer=row["authorizer"], metadata=fields["metadata"], builder=fields["builder"])
if args.mode == "session":
    identity["wallet_signer"] = "session_key"
credentials = json.loads((root / "fixtures/discovery_auth.json").read_text())["credentials"]
credentials["address"] = row["authorizer"]
results, errors = [], []
current = {}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *arguments):
        pass

    def send(self, status, value):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def request(self):
        try:
            self.dispatch()
        except Exception as error:
            errors.append(repr(error))
            self.send(400, dict(error="fixture assertion"))

    do_POST = do_GET = do_DELETE = request

    def dispatch(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        message = (self.headers["POLY_TIMESTAMP"] + self.command + self.path).encode() + body
        signature = base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials["api_secret"]), message, hashlib.sha256).digest()).decode()
        assert hmac.compare_digest(signature, self.headers["POLY_SIGNATURE"])
        assert self.headers["POLY_API_KEY"] == credentials["api_key"]
        assert self.headers["POLY_PASSPHRASE"] == credentials["passphrase"]
        assert self.headers["POLY_ADDRESS"] == identity["signer"]
        if self.command == "POST":
            assert self.path == "/order" and current["post"] == 0
            value = json.loads(body)
            assert value == dict(row["envelope"], postOnly=current["post_only"])
            current["post"] += 1
            current["request_sha256"] = hashlib.sha256(body).hexdigest()
            # The signed SDK order is unchanged. The unsigned routing flag and
            # exact request bytes, including that flag, are authenticated here.
            alternate = body.replace(b'"postOnly":true', b'"postOnly":false') if current["post_only"] else body.replace(b'"postOnly":false', b'"postOnly":true')
            assert alternate != body
            other = (self.headers["POLY_TIMESTAMP"] + self.command + self.path).encode() + alternate
            assert not hmac.compare_digest(signature, base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials["api_secret"]), other, hashlib.sha256).digest()).decode())
            if current["cross"] and current["post_only"]:
                self.send(400, dict(success=False, errorMsg="post-only order would cross"))
                return
            current["accepted"] = True
            current["taker_shares"] = 5_000_000 if current["cross"] else 0
            if current["lost"]:
                self.close_connection = True
                self.connection.shutdown(socket.SHUT_RDWR)
                return
            self.send(200, dict(success=True, orderID=row["order_digest"], status="MATCHED" if current["cross"] else "LIVE"))
        else:
            assert self.command == "GET" and self.path == "/data/order/" + row["order_digest"] and not body
            current["get"] += 1
            if not current["accepted"]:
                self.send(404, dict(error="not found"))
            else:
                self.send(200, dict(id=row["order_digest"], status="MATCHED" if current["cross"] else "LIVE",
                    asset_id=fields["tokenId"], side="BUY", price="0.44", original_size="5",
                    size_matched="5" if current["cross"] else "0", expiration="2000000000",
                    owner=credentials["api_key"], maker_address=fields["maker"], order_type="GTD"))


class Server(ThreadingHTTPServer):
    def server_bind(self):
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


with tempfile.TemporaryDirectory(prefix="pm-post-only-") as temporary:
    work = Path(temporary)
    key_dir = work / "credentials"
    key_dir.mkdir(mode=0o700)
    key_file = key_dir / "pm-signing-key"
    env = dict(os.environ, CREDENTIALS_DIRECTORY=str(key_dir))
    env.pop("PM_ENGINE_PAUSE_AT", None)
    api = work / "api.json"
    api.write_text(json.dumps(credentials)); api.chmod(0o600)
    identity_path = work / "identity.json"
    identity_path.write_text(json.dumps(identity))
    server = Server(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    config = work / "clob.json"
    config.write_text(json.dumps(dict(endpoint=f"http://127.0.0.1:{server.server_port}", credentials_file=api.name)))

    def run(binary, account, action, *arguments, fail=False):
        command = [str(binary), action, str(account)]
        if action in ("place-clob", "recover-clob"):
            command.append(str(config))
        result = subprocess.run(command + list(map(str, arguments)), env=env, capture_output=True, text=True, timeout=15)
        assert not errors, errors
        if fail:
            assert result.returncode != 0, result.stdout
            return result.stderr
        assert result.returncode == 0, (action, result.stderr)
        return json.loads(result.stdout)

    try:
        cases = [("legacy_false", False, False, False), ("maker_live", True, False, False),
                 ("maker_cross", True, True, False), ("ordinary_cross", False, True, False),
                 ("lost_reply", True, False, True)]
        if args.crash:
            cases.append(("committed_before_post", True, False, False))
        for name, post_only, cross, lost in cases:
            current = dict(name=name, post_only=post_only, cross=cross, lost=lost,
                           post=0, get=0, accepted=False, taker_shares=0)
            account = work / name
            binary = legacy if name == "legacy_false" and legacy else engine
            run(binary, account, "init-clob", 10_000_000, fields["tokenId"], identity_path, config)
            value = dict(id=1, salt=1, token=fields["tokenId"], side="BUY", price="0.44", size="5",
                         order_type="GTD", expiration=2_000_000_000, timestamp_ms=1_700_000_000_000)
            input_path = work / "input.json"
            for side in ("BUY", "SELL"):
                for kind in ("FAK", "FOK"):
                    input_path.write_text(json.dumps(dict(value, side=side, order_type=kind, expiration=0, post_only=True)))
                    assert "post-only requires GTC or GTD" in run(engine, account, "place-clob", input_path, fail=True)
            assert current["post"] == 0 and run(engine, account, "info")["orders"] == []
            if post_only:
                value["post_only"] = True
            input_path.write_text(json.dumps(value))
            key_file.write_text(row["private_key"] + "\n"); key_file.chmod(0o600)
            if name == "committed_before_post":
                process = subprocess.Popen([str(engine), "place-clob", str(account), str(config), str(input_path)],
                    env=dict(env, PM_ENGINE_PAUSE_AT="after-prepared-commit"), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                try:
                    with selectors.DefaultSelector() as selector:
                        selector.register(process.stdout, selectors.EVENT_READ)
                        assert selector.select(10), "checkpoint timeout"
                    assert "CHECKPOINT after-prepared-commit" in process.stdout.readline()
                finally:
                    process.kill()
                    process.communicate(timeout=5)
                assert process.returncode == -9 and current["post"] == 0
            else:
                placed = run(binary, account, "place-clob", input_path)
                assert placed["orders"][0]["state"] == ("Unknown" if cross or lost else "Ack")
                assert run(engine, account, "info") == placed
            key_file.unlink()
            info = run(engine, account, "info")
            assert info["orders"][0].get("post_only", False) == post_only
            assert info["orders"][0]["held"] == 2_200_000
            assert info["cash_micros"] == 10_000_000 and info["inventory_micros"] == 0
            if legacy:
                if post_only:
                    current["legacy_rejection"] = run(legacy, account, "info", fail=True).strip()
                else:
                    assert run(legacy, account, "info") == info
            before = current["post"]
            for _ in range(2):
                recovered = run(engine, account, "recover-clob")
                assert current["post"] == before
                assert recovered["orders"][0]["held"] == 2_200_000
                assert recovered["orders"][0]["executed_micros"] == 0
            # The existing FSM retains Ack after a zero-fill LIVE lookup; an
            # initially unknown order is adopted as Live. Preserve that schema.
            state = "UnknownHeld" if not current["accepted"] else "Matched" if cross else "Live" if lost else "Ack"
            assert recovered["orders"][0]["state"] == state, (current, recovered["orders"])
            assert run(engine, account, "info") == recovered
            durable = b"".join(p.read_bytes() for p in account.rglob("*") if p.is_file())
            assert (b"private=2\t" in durable) == post_only
            for canary in [row["private_key"], row["signature"], row["inner_signature"], credentials["api_key"], credentials["api_secret"], credentials["passphrase"]]:
                assert canary.encode() not in durable
            current["state"] = recovered["orders"][0]["state"]
            current["held_micros"] = recovered["orders"][0]["held"]
            results.append(dict(current))
    finally:
        server.shutdown(); server.server_close(); worker.join(timeout=5)

report = dict(mode=args.mode, crash=args.crash, binary_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
              legacy_sha256=hashlib.sha256(legacy.read_bytes()).hexdigest() if legacy else None,
              cases=results, sdk_wire_and_hmac_verified=True, keyless_recovery_no_resend=True,
              redacted_receipts=True, live_orders=0)
if args.output:
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n")
print(json.dumps(report))
