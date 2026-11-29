#!/usr/bin/env python3
"""Default release smoke with public fixture keys and independent HTTP peers.

Build pm-engine and pm-mock-exchange with --release (without fault-injection).
This script never connects to a live venue and needs Python stdlib only.
"""
import argparse
import base64
import hashlib
import hmac
import json
import os
import selectors
import subprocess
import tempfile
import threading
import time
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer
from urllib.parse import parse_qs, urlsplit

parser = argparse.ArgumentParser()
parser.add_argument("--authenticated", action="store_true", help="Exercise format 4 L2 POST/GET/DELETE and redacted journal")
parser.add_argument("--balances", action="store_true", help="Also exercise finalized funds qualification with independent Python RPC peers")
parser.add_argument("--authorizations", action="store_true", help="Also check the fixed ERC-1271 challenge and finite exchange/adapter allowances")
parser.add_argument("--session-key", action="store_true", help="Exercise format 5 with an independently signed session-key oracle")
parser.add_argument("--clock", action="store_true", help="Qualify public server time and use fresh leases for authenticated commands")
parser.add_argument("--binary", type=Path, help="Engine binary (defaults to target/release/pm-engine)")
parser.add_argument("--mock-binary", type=Path, help="Independent mock binary")
parser.add_argument("--segments", action="store_true", help="Seal between authenticated placement, recovery, cancellation and settlement")
parser.add_argument("--previous-binary", type=Path, help="Check clean legacy parity and refusal of published order chains")
options = parser.parse_args()
AUTH, BALANCES = options.authenticated, options.balances
AUTHORIZATIONS = options.authorizations
SESSION = options.session_key
CLOCK = options.clock
if BALANCES and not AUTH:
    parser.error("--balances requires --authenticated")
if AUTHORIZATIONS and not BALANCES:
    parser.error("--authorizations requires --balances")
if SESSION and not AUTHORIZATIONS:
    parser.error("--session-key requires --authenticated --balances --authorizations")
if CLOCK and not AUTH:
    parser.error("--clock requires --authenticated")
if options.segments and not AUTH:
    parser.error("--segments requires --authenticated")
if options.previous_binary and not options.segments:
    parser.error("--previous-binary requires --segments")

ROOT = Path(__file__).resolve().parents[1]
ENGINE = options.binary.resolve() if options.binary else ROOT / "target/release/pm-engine"
MOCK = options.mock_binary.resolve() if options.mock_binary else ROOT / "target/release/pm-mock-exchange"
vectors = json.loads((ROOT / "docs/evidence/signing/identity_vectors.json").read_text())
vector = next(v for v in vectors["orders"] if v["name"] == "ordinary_neg_buy")
identity = dict(protocol_version=2, chain_id=137, exchange=vector["exchange"],
                signature_type=3, maker=vector["fields"]["maker"].lower(),
                signer=vectors["authorizer"], builder=vector["fields"]["builder"],
                metadata=vector["fields"]["metadata"])
session_vectors = json.loads((ROOT / "docs/evidence/signing/session_vectors.json").read_text()) if SESSION else None
key = session_vectors["private_key"] if SESSION else vectors["private_key"]
account_version = 5 if SESSION else (4 if AUTH else 3)
if SESSION:
    identity.update(wallet_signer="session_key", signer=session_vectors["authorizer"])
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
        key_file.write_text(key + "\n")
        key_file.chmod(0o600)
        env = dict(os.environ, CREDENTIALS_DIRECTORY=str(key_dir), PM_ENGINE_PAUSE_AT="after-prepared-commit")

        def run(action, *args):
            command = [str(ENGINE), action, str(work / "journal")]
            if action in ("place", "cancel", "recover"):
                command.append(address)
            if action in ("place-clob", "cancel-clob", "recover-clob"):
                command.append(str(work / "clob.json"))
            reply = subprocess.run(command + list(args), capture_output=True, text=True,
                check=True, timeout=10, env=env)
            return json.loads(reply.stdout)

        seals = []

        def journal_hashes():
            return {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
                    for p in (work / "journal").iterdir() if p.is_file() and p.name != "LOCK"}

        def seal():
            if not options.segments:
                return
            before, hashes = run("info"), journal_hashes()
            view = run("journal-rotate")
            after = journal_hashes()
            assert all(after[name] == digest for name, digest in hashes.items()
                       if name.endswith(".pmj"))
            assert view["segments"] == len(list((work / "journal").glob("*.pmj")))
            assert view["bytes"] == sum(p.stat().st_size for p in (work / "journal").glob("*.pmj"))
            assert run("info") == before
            seals.append(view)

        counts = dict(auth=0, rpc=0, balances=0, authorizations=0, clock=0)
        counts_lock = threading.Lock()
        order_calls, signatures = [], []
        clock_seconds = []
        balance_sample = dict(height=99, hash="0x" + "03" * 32,
                              timestamp=int(time.time()) - 10, cash=10000000, shares=0)
        checking_authorizations, generation = False, 0
        allowances = dict(exchange=5000000, adapter=3000000)
        permission_budgets = {}
        challenge_vectors = session_vectors if SESSION else (json.loads((ROOT / "docs/evidence/signing/authorization_vectors.json").read_text()) if AUTHORIZATIONS else None)

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def send(self, status, body):
                body = body.encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def order_request(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                timestamp = self.headers.get("POLY_TIMESTAMP", "")
                message = (timestamp + self.command + self.path).encode() + body
                expected = base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials["api_secret"]), message, hashlib.sha256).digest()).decode()
                valid = (hmac.compare_digest(self.headers.get("POLY_SIGNATURE", ""), expected)
                    and self.headers.get("POLY_API_KEY") == credentials["api_key"]
                    and self.headers.get("POLY_PASSPHRASE") == credentials["passphrase"]
                    and self.headers.get("POLY_ADDRESS") == eoa)
                if not valid:
                    self.send(401, "authentication failed")
                    return
                if CLOCK:
                    assert clock_seconds[-1] <= int(timestamp) <= int(time.time()) + 4
                order_calls.append(self.command)
                if self.command == "POST":
                    order_body = json.loads(body)["order"]
                    assert type(order_body["salt"]) is int, "CLOB salt must be a JSON number"
                    if SESSION:
                        oracle = next(v for v in session_vectors["rows"] if v["name"] == "release_smoke")
                        expected_order = dict(oracle["fields"], signature=oracle["signature"])
                        expected_order.update(salt=int(expected_order["salt"]), side="BUY",
                                              maker=expected_order["maker"].lower(), signer=expected_order["signer"].lower())
                        # Whole actual wire body, not just our own Rust verifier.
                        assert order_body == expected_order
                        signatures.append(oracle["inner_signature"])
                    signatures.append(order_body["signature"])
                connection = HTTPConnection(address, timeout=3)
                try:
                    connection.request(self.command, self.path, body=body,
                        headers={"POLY-API-KEY": "pm-mock-test-credential", "X-Pm-Owner": credentials["api_key"]})
                    response = connection.getresponse()
                    output = json.loads(response.read())
                    if isinstance(output, dict):
                        output["unknown_secret"] = credentials
                    self.send(response.status, json.dumps(output))
                finally:
                    connection.close()

            def do_DELETE(self):
                self.order_request()

            def do_GET(self):
                if self.path == "/time":
                    assert CLOCK and not any(key.lower().startswith("poly_") for key in self.headers)
                    assert self.headers.get("Cache-Control") == "no-cache, no-store"
                    with counts_lock:
                        counts["clock"] += 1
                    seconds = int(time.time()) + 2
                    clock_seconds.append(seconds)
                    self.send(200, str(seconds))
                    return
                if self.path.startswith("/data/order/"):
                    self.order_request()
                    return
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
                if CLOCK:
                    assert clock_seconds[-1] <= int(timestamp) <= int(time.time()) + 4
                with counts_lock:
                    counts["auth"] += 1
                row = dict(id="python-smoke-trade", taker_order_id=order_hash, asset_id="1234", side="BUY",
                    size="5", price="0.4", status="CONFIRMED", match_time="1700000000", owner=credentials["api_key"],
                    maker_address=wallet, trader_side="TAKER", transaction_hash="0x" + "33" * 32,
                    maker_orders=[], unknown_secret=credentials)
                self.send(200, json.dumps(dict(limit=100, count=1, next_cursor="LTE=", data=[row])))

            def do_POST(self):
                if self.path == "/order":
                    self.order_request()
                    return
                value = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if self.path == "/balances":
                    with counts_lock:
                        counts["authorizations" if checking_authorizations else "balances"] += 1
                    call_id, method, params = value["id"], value["method"], value["params"]
                    if checking_authorizations:
                        if call_id == 1:
                            assert method == "eth_chainId" and params == []
                            result = "0x89"
                        else:
                            assert params[1] == dict(blockHash=balance_sample["hash"], requireCanonical=True)
                            if call_id == 2:
                                assert method == "eth_getCode" and params[0] == wallet
                                result = "0x6000"
                            elif call_id == 3:
                                oracle = next(v for v in challenge_vectors["rows"] if v["kind"] == ("challenge" if SESSION else 3)
                                    and v["exchange"] == identity["exchange"] and v["block"] == balance_sample["hash"]
                                    and v["generation"] == generation)
                                signature = bytes.fromhex(oracle["signature"][2:])
                                assert len(signature) == (480 if SESSION else 317)
                                calldata = "0x1626ba7e" + oracle["order_digest" if SESSION else "digest"][2:] + format(64, "064x") + format(len(signature), "064x")
                                calldata += signature.hex() + "00" * ((-len(signature)) % 32)
                                assert method == "eth_call"
                                assert params[0] == {"from": identity["exchange"], "to": wallet, "data": calldata}
                                signatures.append(oracle["signature"])
                                if SESSION:
                                    signatures.append(oracle["inner_signature"])
                                result = "0x1626ba7e" + "00" * 28
                            else:
                                assert method == "eth_call" and call_id in (4, 5, 6, 7)
                                cash = call_id in (4, 6)
                                spender = "0xd91e80cf2e7be2e162c6513ced06f1dd0da35296" if call_id >= 6 else identity["exchange"]
                                contract = "0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb" if cash else "0x4d97dcd97ec945f40cf65f87097ace5ea0476045"
                                calldata = ("0xdd62ed3e" if cash else "0xe985e9c5") + wallet[2:].rjust(64, "0") + spender[2:].rjust(64, "0")
                                assert params[0] == dict(to=contract, data=calldata)
                                result = "0x" + format(allowances["adapter" if call_id >= 6 else "exchange"] if cash else 1, "064x")
                        self.send(200, json.dumps(dict(jsonrpc="2.0", id=call_id, result=result)))
                        return
                    if call_id == 1:
                        assert method == "eth_chainId" and params == []
                        result = "0x89"
                    elif call_id in (2, 3):
                        assert method == "eth_getBlockByNumber"
                        assert params == ["finalized" if call_id == 2 else hex(balance_sample["height"]), False]
                        result = dict(number=hex(balance_sample["height"]), hash=balance_sample["hash"],
                                      timestamp=hex(balance_sample["timestamp"]), unknown_secret=credentials)
                    else:
                        assert method == "eth_call" and call_id in (4, 5)
                        assert params[1] == dict(blockHash=balance_sample["hash"], requireCanonical=True)
                        expected_contract = "0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb" if call_id == 4 else "0x4d97dcd97ec945f40cf65f87097ace5ea0476045"
                        calldata = ("0x70a08231" if call_id == 4 else "0x00fdd58e") + wallet[2:].rjust(64, "0")
                        if call_id == 5:
                            calldata += format(1234, "064x")
                        assert params[0] == dict(to=expected_contract, data=calldata)
                        result = "0x" + format(balance_sample["cash" if call_id == 4 else "shares"], "064x")
                    self.send(200, json.dumps(dict(jsonrpc="2.0", id=call_id, result=result)))
                    return
                field = {1: "chain", 2: "receipt", 3: "finalized", 4: "canonical"}[value["id"]]
                with counts_lock:
                    counts["rpc"] += 1
                self.send(200, reading[field])

        class LoopbackServer(ThreadingHTTPServer):
            def server_bind(self):
                # HTTPServer otherwise performs reverse DNS in getfqdn(), which
                # can block even for loopback. This fixture needs no host lookup.
                TCPServer.server_bind(self)
                self.server_name, self.server_port = self.server_address

        def start_server():
            server = LoopbackServer(("127.0.0.1", 0), Handler)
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
        (work / "balances.json").write_text(json.dumps(dict(providers=[rpc_a + "/balances", rpc_b + "/balances"])))
        account_file = work / "identity.json"
        account_file.write_text(json.dumps(identity))
        opened = run("init-clob", "10000000", "1234", str(account_file), str(work / "clob.json")) if AUTH else run("init-account", "10000000", "1234", str(account_file))
        assert opened["account"] == identity and opened["accounting_version"] == account_version
        if options.previous_binary:
            old = subprocess.run([str(options.previous_binary.resolve()), "info", str(work / "journal")],
                                 capture_output=True, text=True, check=True, timeout=10)
            assert json.loads(old.stdout) == opened
        if CLOCK:
            # Public time qualification must not need either credential file.
            key_file.unlink()
            secret.unlink()
            env["PM_ENGINE_PAUSE_AT"] = "after-clock-read"
            checked_clock = run("check-clock")
            assert checked_clock["clock"]["gate"] == "Checked"
            assert not checked_clock["live_placement_qualified"]
            key_file.write_text(key + "\n")
            key_file.chmod(0o600)
            secret.write_text(json.dumps(credentials))
            secret.chmod(0o600)
            env["PM_ENGINE_PAUSE_AT"] = "after-prepared-commit"
        if BALANCES:
            env["PM_ENGINE_PAUSE_AT"] = "after-balance-commit"
            first = run("reconcile-balances", str(work / "balances.json"))
            assert first["balances"]["gate"] == "Held" and not first["funds_qualified"]
            qualified = run("reconcile-balances", str(work / "balances.json"))
            assert qualified["balances"]["gate"] == "Open" and qualified["funds_qualified"]
            assert qualified["available_cash_micros"] == 10000000
            env["PM_ENGINE_PAUSE_AT"] = "after-prepared-commit"
        if AUTHORIZATIONS:
            checking_authorizations, generation = True, 1
            env["PM_ENGINE_PAUSE_AT"] = "after-authorization-begin"
            checked = run("check-authorizations", str(work / "balances.json"))
            checking_authorizations = False
            assert checked["authorizations"]["gate"] == "Checked" and checked["available_cash_micros"] == 3000000
            permission_budgets["before_order"] = checked["available_cash_micros"]
        order = json.loads((ROOT / "examples/loopback-buy.json").read_text())
        order["cash_fee_cap"] = 100000
        (work / "input.json").write_text(json.dumps(order))
        seal()
        placed = run("place-clob" if AUTH else "place", str(work / "input.json"))
        if AUTHORIZATIONS:
            assert placed["available_cash_micros"] == 700000
            permission_budgets["after_prepared"] = placed["available_cash_micros"]
        key_file.unlink()
        account_file.unlink()
        seal()
        run("recover-clob" if AUTH else "recover")
        seal()
        progress = run("cancel-clob" if AUTH else "cancel", "1")
        seal()
        order_hash = progress["orders"][0]["hash"]
        if SESSION:
            assert order_hash == next(v["order_digest"] for v in session_vectors["rows"] if v["name"] == "release_smoke")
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
        args = ("1", str(work / "clob.json"), str(work / "rpc.json"))
        booked = run("sync-trades", *args)
        assert (booked["cash_micros"], booked["inventory_micros"], booked["cash_fees_micros"]) == (7970000, 5000000, 30000)
        assert booked["account"] == identity and not booked["alarm"] and not booked["financial_pending"]
        refreshed = run("sync-trades", *args)
        if CLOCK:
            assert {k: v for k, v in refreshed.items() if k != "clock"} == {k: v for k, v in booked.items() if k != "clock"}
            assert refreshed["clock"]["gate"] == "Checked"
            booked = refreshed
        else:
            assert refreshed == booked
        assert counts == dict(auth=2, rpc=8, balances=20 if BALANCES else 0, authorizations=14 if AUTHORIZATIONS else 0, clock=6 if CLOCK else 0)
        if BALANCES:
            assert booked["available_cash_micros"] == (970000 if AUTHORIZATIONS else 7970000) and booked["available_shares_micros"] == 0
            if AUTHORIZATIONS:
                permission_budgets["after_settlement"] = booked["available_cash_micros"]
            balance_sample.update(height=100, hash="0x" + "44" * 32, cash=7970000, shares=5000000)
            env["PM_ENGINE_PAUSE_AT"] = "after-balance-read"
            booked = run("reconcile-balances", str(work / "balances.json"))
            assert booked["funds_qualified"] and booked["available_shares_micros"] == (0 if AUTHORIZATIONS else 5000000)
            assert booked["balances"]["expected"] == dict(cash_micros=7970000, share_micros=5000000)
            assert counts["balances"] == 30
            if AUTHORIZATIONS:
                assert booked["authorizations"]["gate"] == "Held" and booked["available_cash_micros"] == 0
                permission_budgets["after_balance_block_changed"] = booked["available_cash_micros"]
                # Recovery/cancel above ran with no key. Restore only this
                # public fixture key for the second read-only challenge.
                key_file.write_text(key + "\n")
                key_file.chmod(0o600)
                checking_authorizations, generation = True, 2
                allowances["exchange"] = 2970000
                env["PM_ENGINE_PAUSE_AT"] = "after-authorization-read"
                booked = run("check-authorizations", str(work / "balances.json"))
                checking_authorizations = False
                key_file.unlink()
                assert booked["authorizations"]["gate"] == "Checked"
                assert (booked["available_cash_micros"], booked["available_shares_micros"]) == (2970000, 5000000)
                assert counts["authorizations"] == 28
                permission_budgets["after_authorization_refresh"] = booked["available_cash_micros"]
        secret.unlink()
        for config_name in ("clob.json", "rpc.json", "balances.json"):
            (work / config_name).unlink()
        for server, worker in servers:
            server.shutdown()
            server.server_close()
            worker.join(timeout=3)
        servers.clear()
        assert run("info") == booked
        seal()
        if options.previous_binary:
            before = journal_hashes()
            old = subprocess.run([str(options.previous_binary.resolve()), "info", str(work / "journal")],
                                 capture_output=True, text=True, timeout=10)
            assert old.returncode != 0 and not old.stdout
            assert journal_hashes() == before
        segment = b"".join(p.read_bytes() for p in sorted((work / "journal").glob("*.pmj")))
        canaries = [credentials[f] for f in ("api_key", "api_secret", "passphrase")]
        canaries += [key[2:], str(key_dir)] + signatures
        canaries += [value.removeprefix("0x") for value in signatures]
        assert all(value.encode() not in segment and value.encode().hex().encode() not in segment for value in canaries)
        assert all(bytes.fromhex(value.removeprefix("0x")) not in segment for value in signatures)
        posts = sum(line.startswith("ATTEMPT\tPOST\t/order\t") for line in (work / "venue-log").read_text().splitlines())
        assert posts == 1
        assert not AUTH or (order_calls.count("POST") == 1 and order_calls.count("DELETE") == 1 and order_calls.count("GET") >= 1)
        result = dict(accounting_version=account_version, signature_type=3, exchange="neg-risk", default_release=options.binary is None,
            python_hmac_verified=True, authenticated_order_calls=len(order_calls), auth_reads=counts["auth"], rpc_reads=counts["rpc"], cash_micros=7970000,
            inventory_micros=5000000, fees_micros=30000, posts=posts, offline_replay_identical=True,
            balance_reads=counts["balances"], balance_gate_exercised=BALANCES,
            authorization_reads=counts["authorizations"], authorization_gate_exercised=AUTHORIZATIONS,
            python_zero_challenge_verified=AUTHORIZATIONS,
            signing_key_removed_before_recovery=True, credential_canaries_absent=True, fault_hook_ignored=True)
        if AUTHORIZATIONS:
            result["permission_cash_budgets_micros"] = permission_budgets
        if SESSION:
            result.update(wallet_signer="session_key", official_sdk_session_order_verified=True,
                          official_sdk_session_challenges_verified=True)
        if CLOCK:
            result.update(public_clock_reads=counts["clock"], clock_gate_exercised=True,
                          corrected_authentication_time=True, clock_qualification_without_credentials=True,
                          binary_sha256=hashlib.sha256(ENGINE.read_bytes()).hexdigest())
        if options.segments:
            assert len(seals) == 5 and seals[-1]["segments"] == 6
            result.update(seals=seals, segmented_money_replay_identical=True,
                          legacy_parity_and_chain_refusal=bool(options.previous_binary),
                          binary_sha256=hashlib.sha256(ENGINE.read_bytes()).hexdigest(),
                          previous_sha256=hashlib.sha256(options.previous_binary.read_bytes()).hexdigest()
                          if options.previous_binary else None,
                          journal_hashes=journal_hashes())
        print(json.dumps(result))
    finally:
        for server, worker in servers:
            server.shutdown()
            server.server_close()
            worker.join(timeout=3)
        venue.kill()
        venue.wait(timeout=5)
