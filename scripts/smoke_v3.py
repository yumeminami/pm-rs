#!/usr/bin/env python3
"""Independent loopback V3 BUY/SELL, RPC, SDK-wire and keyless replay smoke.

Python stdlib only. All keys are public fixtures. Never contacts a live service.
Run against a default-feature release binary, not a fault-injection build.
"""
import argparse
import base64
import hashlib
import hmac
import json
import os
import socket
import subprocess
import tempfile
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer

parser = argparse.ArgumentParser()
parser.add_argument("--mode", choices=("eoa", "owner", "session"), default="session")
parser.add_argument("--buy-kind", choices=("GTD", "GTC", "FAK", "FOK"), default="GTD")
parser.add_argument("--post-only", action="store_true", help="Verify maker-only limit BUY and SELL on the authenticated wire")
parser.add_argument("--binary", type=Path)
parser.add_argument("--legacy-binary", type=Path, help="Write BUY with this retained binary; continue SELL with --binary and verify both readers")
parser.add_argument("--crash-at", choices=("after-response-commit",))
parser.add_argument("--single-order-test", action="store_true", help="Exercise the capped Maker test path, including lost POST and cancel recovery")
args = parser.parse_args()
mode, buy_kind = args.mode, args.buy_kind
root = Path(__file__).resolve().parents[1]
engine = args.binary.resolve() if args.binary else root / "target/release/pm-engine"
legacy = args.legacy_binary.resolve() if args.legacy_binary else None
writer = legacy or engine
rows = json.loads((root / "docs/evidence/signing/v3_vectors.json").read_text())["rows"]
orders = [next(r for r in rows if r["mode"] == mode and r["kind"] == "smoke" and r["fields"]["side"] == side) for side in (0, 1)]
budget = buy_kind in ("FAK", "FOK")
assert not (budget and args.post_only), "post-only requires GTC or GTD"
assert not args.single_order_test or (buy_kind == "GTD" and not legacy and not args.crash_at)
if budget:
    budgets = json.loads((root / "docs/evidence/signing/budget_vectors.json").read_text())["orders"]
    orders[0] = next(r for r in budgets if r["mode"] == mode and r["kind"] == buy_kind)
first = orders[0]
fields = first["fields"]
token, maker = fields["tokenId"], fields["maker"]
identity = dict(protocol_version=3, chain_id=137, exchange=first["exchange"],
    signature_type=fields["signatureType"], maker=maker, signer=first["authorizer"],
    builder=fields["builder"], metadata=fields["metadata"])
if mode == "session":
    identity["wallet_signer"] = "session_key"
credentials = json.loads((root / "fixtures/discovery_auth.json").read_text())["credentials"]
credentials["address"] = first["authorizer"]
pusd = "0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb"
positions = "0x006f54f7f9a22e0000cc2ab60031000000ae9fef"
topic = json.loads((root / "fixtures/ctf_v2_receipts.json").read_text())["topic"]


def word(value):
    return format(value, "064x")


def order_terms(side):
    kind = buy_kind if side == "BUY" else "GTD"
    return kind, 2_000_000_000 if kind == "GTD" else 0


with tempfile.TemporaryDirectory(prefix="pm-rs-v3-smoke-") as directory:
    work = Path(directory)
    key_dir = work / "credentials"
    key_dir.mkdir(mode=0o700)
    key_file = key_dir / "pm-signing-key"
    api_file = work / "api.json"
    env = dict(os.environ, CREDENTIALS_DIRECTORY=str(key_dir))
    env.pop("PM_ENGINE_PAUSE_AT", None)
    counts = dict(time=0, post=0, get=0, delete=0, balances=0, authorizations=0, receipts=0, market=0)
    errors, servers, signatures = [], [], []
    reader_checks = []
    lock = threading.Lock()
    phase, generation = "balances", 0
    if args.single_order_test:
        # Keep the fixture's clock and block samples fresh through the test.
        while not 2 <= int(time.time()) % 300 < 155:
            time.sleep(.25)
    sample = dict(height=99, hash="0x" + "03" * 32, timestamp=int(time.time()) - 10, cash=10_000_000, shares=0)
    received = set()
    metadata = json.loads((root / "fixtures/market_position_5m.json").read_text())
    metadata["slug"] = "btc-updown-5m-1795709400"
    metadata["closed"] = True
    test_order = dict(open_page_cursor="", hash=None, canceled=False)
    if args.single_order_test:
        counts["open_orders"] = 0

    def key():
        key_file.write_text(first["private_key"] + "\n")
        key_file.chmod(0o600)

    def run(action, *arguments, failure=False, crash=False, binary=None):
        command = [str(binary or writer), action, str(work / "account")]
        if action in ("place-clob", "check-clob-test", "place-clob-test", "recover-clob", "cancel-clob"):
            command.append(str(work / "clob.json"))
        if crash:
            process = subprocess.Popen(command + list(arguments), text=True, stdout=subprocess.PIPE,
                stderr=subprocess.PIPE, env=dict(env, PM_ENGINE_PAUSE_AT=args.crash_at))
            try:
                output, error = process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                output, error = process.communicate(timeout=3)
                assert "CHECKPOINT " + args.crash_at in output, (output, error)
                assert process.returncode == -9 and not errors
                return
            raise AssertionError(("fault hook did not stop", process.returncode, output, error))
        process = subprocess.run(command + list(arguments), text=True, capture_output=True, env=env, timeout=12)
        assert not errors, errors
        if failure:
            message = failure if isinstance(failure, str) else "collateral-budget accounting"
            assert process.returncode and message in process.stderr, process.stderr
            return
        assert process.returncode == 0, (action, process.stderr)
        return json.loads(process.stdout)

    def verify_readers(label):
        if legacy:
            segments = sorted((work / "account").glob("*.pmj"))
            before = [p.read_bytes() for p in segments]
            old, new = run("info", binary=legacy), run("info", binary=engine)
            assert old == new, (label, "cross-version execution replay differs")
            assert [p.read_bytes() for p in segments] == before
            reader_checks.append(label)

    def receipt(order_id):
        row = orders[order_id - 1]
        side = row["fields"]["side"]
        tx, block = "0x" + f"{0x32 + order_id:02x}" * 32, "0x" + f"{3 + order_id:02x}" * 32
        buy_shares = 2_750_000 if budget else 2_500_000
        buy_cash = 1_100_000 if budget else 1_000_000
        allocations = [(buy_cash, buy_shares, 20_000), (buy_cash, buy_shares, 10_000)] if side == 0 else [(1_250_000, 2_500_000, 5_000)] * 2
        logs = []
        for index, (cash, shares, fee) in enumerate(allocations):
            making, taking = (cash, shares) if side == 0 else (shares, cash)
            data = "0x" + "".join(word(v) for v in (side, int(token), making, taking, fee))
            data += fields["builder"][2:] + fields["metadata"][2:]
            logs.append(dict(address=identity["exchange"], topics=[topic, row["order_digest"],
                "0x" + maker[2:].rjust(64, "0"), "0x" + "66" * 32], data=data,
                blockHash=block, blockNumber=hex(99 + order_id), transactionHash=tx, logIndex=hex(index), removed=False))
        # Indexed addresses must use standard zero ABI padding.
        for log in logs:
            log["topics"][3] = "0x" + "00" * 12 + "66" * 20
        return dict(transactionHash=tx, blockHash=block, blockNumber=hex(99 + order_id), status="0x1", logs=logs)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def send(self, value, status=200):
            body = json.dumps(value).encode()
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def handle_request(self):
            try:
                self.dispatch()
            except Exception as error:
                with lock:
                    errors.append(repr(error))
                self.send(dict(error="fixture assertion"), 400)

        do_GET = do_POST = do_DELETE = handle_request

        def dispatch(self):
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            if self.path == "/time" or self.path == "/markets/" + metadata["id"]:
                assert self.command == "GET" and not any(h.lower().startswith("poly_") for h in self.headers)
                field = "time" if self.path == "/time" else "market"
                with lock:
                    counts[field] += 1
                self.send(int(time.time()) + 2 if field == "time" else metadata)
                return
            if self.path in ("/order", "/data/orders") or self.path.startswith("/data/order/"):
                timestamp = self.headers["POLY_TIMESTAMP"]
                message = (timestamp + self.command + self.path).encode() + body
                signature = base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials["api_secret"]), message, hashlib.sha256).digest()).decode()
                assert hmac.compare_digest(signature, self.headers["POLY_SIGNATURE"])
                assert self.headers["POLY_API_KEY"] == credentials["api_key"]
                assert self.headers["POLY_PASSPHRASE"] == credentials["passphrase"]
                assert self.headers["POLY_ADDRESS"] == identity["signer"]
                assert int(time.time()) <= int(timestamp) <= int(time.time()) + 4
                if self.path == "/data/orders":
                    assert args.single_order_test and self.command == "GET"
                    counts["open_orders"] += 1
                    self.send(dict(count=0, data=[], next_cursor=test_order["open_page_cursor"]))
                    return
                with lock:
                    counts[self.command.lower()] += 1
                if args.single_order_test:
                    if self.command == "POST":
                        envelope = json.loads(body)
                        actual_order = envelope["order"]
                        expected_order = dict(first["envelope"]["order"],
                            timestamp=str(test_order["timestamp_ms"]), expiration=str(test_order["expiration"]))
                        signature = actual_order.pop("signature")
                        expected_order.pop("signature")
                        assert actual_order == expected_order
                        assert envelope == dict(order=expected_order, owner=credentials["api_key"],
                            orderType="GTD", postOnly=True, deferExec=False)
                        signatures.append(signature)
                        self.connection.shutdown(socket.SHUT_RDWR)
                    elif self.command == "GET":
                        order_hash = self.path.removeprefix("/data/order/")
                        assert counts["post"] == 1 and len(bytes.fromhex(order_hash[2:])) == 32
                        assert test_order["hash"] in (None, order_hash)
                        test_order["hash"] = order_hash
                        self.send(dict(id=order_hash, status="CANCELED" if test_order["canceled"] else "LIVE",
                            asset_id=token, side="BUY", price="0.44", original_size="5", size_matched="0",
                            expiration=str(test_order["expiration"]), owner=credentials["api_key"],
                            maker_address=maker, order_type="GTD"))
                    else:
                        assert self.command == "DELETE" and json.loads(body) == {"orderID": test_order["hash"]}
                        test_order["canceled"] = True
                        self.send(dict(canceled=[test_order["hash"]], not_canceled={}))
                    return
                if self.command == "POST":
                    actual = json.loads(body)
                    order_id = actual["order"]["salt"]
                    assert type(order_id) is int and order_id in (1, 2) and order_id not in received
                    row = orders[order_id - 1]
                    signed = row["envelope"]
                    kind, expiration = order_terms(signed["order"]["side"])
                    expected_order = dict(signed["order"], expiration=str(expiration))
                    assert actual == dict(signed, order=expected_order, orderType=kind, postOnly=args.post_only)
                    received.add(order_id)
                    signatures.extend([row["signature"], row["inner_signature"]])
                    self.send(dict(success=True, orderID=row["order_digest"], status="DELAYED" if order_id == 1 else "LIVE"))
                elif self.command == "GET":
                    row = next(r for r in orders if self.path == "/data/order/" + r["order_digest"])
                    assert int(row["fields"]["salt"]) in received
                    is_budget = budget and row["fields"]["side"] == 0
                    side = row["envelope"]["order"]["side"]
                    kind, expiration = order_terms(side)
                    self.send(dict(id=row["order_digest"], status="MATCHED", asset_id=token,
                        side=side, price="0.43" if is_budget else "0.44",
                        original_size="5.1162" if is_budget else "5", size_matched="5.5" if is_budget else "5",
                        expiration=str(expiration), owner=credentials["api_key"], maker_address=maker,
                        order_type=kind))
                else:
                    raise AssertionError("terminal cancel must not send DELETE")
                return
            assert self.command == "POST"
            request = json.loads(body)
            call_id, method, params = request["id"], request["method"], request["params"]
            if self.path == "/balances":
                with lock:
                    counts[phase] += 1
                if call_id == 1:
                    assert method == "eth_chainId" and params == []
                    result = "0x89"
                elif phase == "balances" and call_id in (2, 3):
                    assert method == "eth_getBlockByNumber"
                    assert params == ["finalized" if call_id == 2 else hex(sample["height"]), False]
                    result = dict(number=hex(sample["height"]), hash=sample["hash"], timestamp=hex(sample["timestamp"]))
                else:
                    assert params[1] == dict(blockHash=sample["hash"], requireCanonical=True)
                    if phase == "authorizations" and call_id == 2:
                        assert method == "eth_getCode" and params[0] == maker and mode != "eoa"
                        result = "0x6000"
                    elif phase == "authorizations" and call_id == 3:
                        oracle = next(r for r in rows if r["mode"] == mode and r["kind"] == "challenge" and r["generation"] == generation)
                        raw = bytes.fromhex(oracle["signature"][2:])
                        data = "0x1626ba7e" + oracle["order_digest"][2:] + word(64) + word(len(raw)) + raw.hex() + "00" * (-len(raw) % 32)
                        assert method == "eth_call" and params[0] == dict(to=maker, data=data, **{"from": identity["exchange"]})
                        signatures.extend([oracle["signature"], oracle["inner_signature"]])
                        result = "0x1626ba7e" + "00" * 28
                    else:
                        assert method == "eth_call" and call_id in (4, 5), "V3 must not query the CTF adapter"
                        cash = call_id == 4
                        selector = ("dd62ed3e" if cash else "e985e9c5") if phase == "authorizations" else ("70a08231" if cash else "00fdd58e")
                        data = "0x" + selector + maker[2:].rjust(64, "0")
                        if phase == "authorizations":
                            data += identity["exchange"][2:].rjust(64, "0")
                        elif not cash:
                            data += word(int(token))
                        assert params[0] == dict(to=pusd if cash else positions, data=data)
                        value = (5_000_000 if cash else 1) if phase == "authorizations" else sample["cash" if cash else "shares"]
                        result = "0x" + word(value)
            else:
                assert self.path in ("/receipts/1", "/receipts/2")
                proof = receipt(int(self.path[-1]))
                with lock:
                    counts["receipts"] += 1
                if call_id == 1:
                    assert method == "eth_chainId" and params == []
                    result = "0x89"
                elif call_id == 2:
                    assert method == "eth_getTransactionReceipt" and params == [proof["transactionHash"]]
                    result = proof
                else:
                    assert method == "eth_getBlockByNumber" and call_id in (3, 4)
                    assert params == ["finalized" if call_id == 3 else proof["blockNumber"], False]
                    result = dict(number=proof["blockNumber"], hash=proof["blockHash"])
            self.send(dict(jsonrpc="2.0", id=call_id, result=result))

    class Server(ThreadingHTTPServer):
        def server_bind(self):
            TCPServer.server_bind(self)  # Avoid reverse DNS in HTTPServer.
            self.server_name, self.server_port = self.server_address

    try:
        origins = []
        for _ in range(3):
            server = Server(("127.0.0.1", 0), Handler)
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            servers.append((server, worker))
            origins.append("http://127.0.0.1:" + str(server.server_port))
        key()
        api_file.write_text(json.dumps(credentials)); api_file.chmod(0o600)
        (work / "clob.json").write_text(json.dumps(dict(endpoint=origins[0], credentials_file=api_file.name)))
        (work / "identity.json").write_text(json.dumps(identity))
        (work / "balances.json").write_text(json.dumps(dict(providers=[u + "/balances" for u in origins[1:]])))
        opened = run("init-clob", "10000000", token, str(work / "identity.json"), str(work / "clob.json"))
        assert opened["account"] == identity and not opened["live_placement_qualified"]
        (work / "identity.json").unlink()
        key_file.unlink()
        assert run("check-clock")["clock"]["gate"] == "Checked"
        assert run("reconcile-balances", str(work / "balances.json"))["balances"]["gate"] == "Held"
        assert run("reconcile-balances", str(work / "balances.json"))["funds_qualified"]
        key()
        phase, generation = "authorizations", 1
        assert run("check-authorizations", str(work / "balances.json"))["available_cash_micros"] == 5_000_000
        key_file.unlink()
        if args.single_order_test:
            start = int(time.time()) // 300 * 300
            metadata.update(slug=f"btc-updown-5m-{start}", closed=False, closedTime=None,
                            acceptingOrders=True, active=True, enableOrderBook=True,
                            endDate=datetime.fromtimestamp(start + 300, timezone.utc).isoformat(),
                            positionIds=[token, str(int(token) + 1)])
            (work / "market.json").write_text(json.dumps(dict(endpoint=origins[0], market_id=metadata["id"], outcome="Up")))
            assert run("check-market", str(work / "market.json"))["market"]["gate"] == "Checked"
            timestamp_ms = time.time_ns() // 1_000_000
            test_order.update(timestamp_ms=timestamp_ms, expiration=start + 360)
            intent = dict(token=token, price="0.44", size="5", timestamp_ms=timestamp_ms,
                          id=1, salt=1, side="BUY", order_type="GTD", expiration=start + 360, post_only=True)
            input_path = work / "input.json"
            input_path.write_text(json.dumps(intent))
            run("place-clob-test", str(input_path), "2199999", failure="test cash commitment exceeds cap")
            test_order["open_page_cursor"] = "MQ=="
            run("place-clob-test", str(input_path), "2200000", failure="requires no working orders on the venue")
            assert counts["post"] == 0 and not run("info")["orders"]
            test_order["open_page_cursor"] = "LTE="
            checked_test = run("check-clob-test", str(input_path), "2200000")
            assert checked_test["test_preflight"] == "checked" and not checked_test["account"]["orders"]
            assert counts["post"] == 0
            key()
            order = run("place-clob-test", str(input_path), "2200000")["orders"][0]
            assert order["state"] == "Unknown" and order["held"] == 2_200_000
            key_file.unlink()
            run("place-clob-test", str(input_path), "2200000", failure="requires a fresh id")
            assert run("recover-clob")["orders"][0]["state"] == "Live"
            canceled = run("cancel-clob", "1")
            assert canceled["orders"][0]["state"] == "Canceled"
            assert canceled["ledger_available_cash_micros"] == 10_000_000
            assert canceled["orders"][0]["held"] == 0
            assert not canceled["financial_pending"]
            assert run("recover-clob")["orders"][0]["state"] == "Canceled"
            assert run("check-market", str(work / "market.json"))["available_cash_micros"] == 5_000_000
            assert counts["post"] == 1 and counts["delete"] == 1 and counts["open_orders"] == 3
            durable = b"".join(p.read_bytes() for p in (work / "account").rglob("*") if p.is_file())
            for secret in [first["private_key"], credentials["api_key"], credentials["api_secret"], credentials["passphrase"], *signatures]:
                assert secret.encode() not in durable
            print(json.dumps(dict(counts=counts, recovered_without_key=True, duplicate_blocked=True,
                                  test_hold_released_only_after_cancel_lookup=True)))
            raise SystemExit(0)
        base = dict(token=token, price="0.44", size="5", timestamp_ms=1700000000000, cash_fee_cap=100000)
        for kind in ("FAK", "FOK"):
            (work / "input.json").write_text(json.dumps(dict(base, id=1, salt=1, side="BUY", order_type=kind, expiration=0)))
            run("place-clob", str(work / "input.json"), failure=True)
        assert counts["post"] == 0 and run("info")["orders"] == []
        final_shares = 500_000 if budget else 0
        final_cash = 10_260_000 if budget else 10_460_000
        for order_id, side, cash, shares in [(1, "BUY", 7_770_000 if budget else 7_970_000, 5_000_000 + final_shares), (2, "SELL", final_cash, final_shares)]:
            if order_id == 2:
                writer = engine
            key()
            kind, expiration = order_terms(side)
            intent = dict(base, id=order_id, salt=order_id, side=side, order_type=kind, expiration=expiration)
            if args.post_only:
                intent["post_only"] = True
            if budget and order_id == 1:
                del intent["size"]
                intent.update(price="0.43", buy_budget=dict(version=1, cash="2.20", tick="0.01"))
            (work / "input.json").write_text(json.dumps(intent))
            placed = run("place-clob", str(work / "input.json"), crash=bool(args.crash_at and order_id == 1))
            if placed is not None:
                assert placed["orders"][order_id - 1]["state"] == ("Unknown" if order_id == 1 else "Ack"), placed["orders"]
            key_file.unlink()
            recovered = run("recover-clob")
            verify_readers(f"{side}_matched_before_receipt")
            if budget and order_id == 1:
                assert not recovered["alarm"] and recovered["financial_pending"]
                assert recovered["orders"][0]["held"] == 2_300_000
            (work / "receipts.json").write_text(json.dumps(dict(providers=[u + f"/receipts/{order_id}" for u in origins[1:]])))
            settled = run("settle", str(order_id), receipt(order_id)["transactionHash"], str(work / "receipts.json"))
            assert (settled["cash_micros"], settled["inventory_micros"]) == (cash, shares)
            assert not settled["alarm"] and not settled["financial_pending"]
            assert run("settle", str(order_id), receipt(order_id)["transactionHash"], str(work / "receipts.json")) == settled
            verify_readers(f"{side}_final_duplicate_receipt")
            phase = "balances"
            sample.update(height=99 + order_id, hash=receipt(order_id)["blockHash"], timestamp=int(time.time()) - 2, cash=cash, shares=shares)
            refreshed = run("reconcile-balances", str(work / "balances.json"))
            assert refreshed["funds_qualified"] and refreshed["authorizations"]["gate"] == "Held"
            phase, generation = "authorizations", order_id + 1
            key()
            checked = run("check-authorizations", str(work / "balances.json"))
            assert checked["authorizations"]["gate"] == "Checked" and checked["available_shares_micros"] == shares
            verify_readers(f"{side}_qualified_balances")
        assert checked["cash_fees_micros"] == 40_000 and counts["post"] == 2
        key_file.unlink()
        run("cancel-clob", "2")
        (work / "market.json").write_text(json.dumps(dict(endpoint=origins[0], market_id=metadata["id"], outcome="Up")))
        closed = run("check-market", str(work / "market.json"))
        assert closed["market"]["gate"] == "Held" and closed["market"]["state"]["closed_seen"]
        assert counts["delete"] == 0 and counts["balances"] == 40 and counts["receipts"] == 32
        assert counts["authorizations"] == (18 if mode == "eoa" else 30)
        api_file.unlink()
        (work / "clob.json").unlink()
        expected = run("info")
        for server, worker in servers:
            server.shutdown(); server.server_close(); worker.join(timeout=3)
        servers.clear()
        assert run("info") == expected
        verify_readers("offline_without_credentials")
        durable = b"".join(p.read_bytes() for p in (work / "account").rglob("*") if p.is_file())
        for canary in [first["private_key"], credentials["api_key"], credentials["api_secret"], credentials["passphrase"], *signatures]:
            assert canary.encode() not in durable
        assert b"exchange-v3:137:0x" in durable and b"position_manager" in durable
        print(json.dumps(dict(mode=mode, buy_kind=buy_kind, post_only=args.post_only, crash_at=args.crash_at, default_release=args.binary is None,
            binary_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
            legacy_binary_sha256=hashlib.sha256(legacy.read_bytes()).hexdigest() if legacy else None,
            cross_version_reader_checks=reader_checks,
            counts=counts, cash_micros=final_cash, inventory_micros=final_shares, cash_fees_micros=40_000,
            sdk_wire_and_challenges_verified=True, position_manager_rpc_targets_verified=True,
            share_target_fak_fok_buys_rejected_without_key=True, explicit_budget_verified=budget, duplicate_receipts_idempotent=True,
            delayed_order_recovered_without_key=True, closed_market_held=True,
            offline_replay_identical=True, credential_canaries_absent=True, live_orders=0)))
    finally:
        for server, worker in servers:
            server.shutdown(); server.server_close(); worker.join(timeout=3)
