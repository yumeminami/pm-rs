#!/usr/bin/env python3
"""Independent automatic V3 buy/receipt/funds/permission/sell service oracle.

Public fixture keys, loopback only, Python stdlib. No manual settle/sync commands.
The first BUY receipt stays unavailable until the later one has been booked.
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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer
from urllib.parse import parse_qs, urlsplit

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--mode", choices=("eoa", "owner", "session"), default="session")
parser.add_argument("--binary", type=Path)
parser.add_argument("--previous-binary", type=Path, help="cross-read the final journal with a frozen earlier engine")
parser.add_argument("--cursor-cycle", action="store_true")
parser.add_argument("--crash-at-execution-commit", action="store_true")
args = parser.parse_args()
if args.cursor_cycle and args.crash_at_execution_commit:
    parser.error("exercise the cursor and execution-commit fault profiles separately")
repo = Path(__file__).resolve().parents[1]
engine = args.binary.resolve() if args.binary else repo / "target/release/pm-engine"
ctl = engine.with_name("pm-ctl")
rows = json.loads((repo / "docs/evidence/signing/v3_vectors.json").read_text())["rows"]
buy = next(r for r in json.loads((repo / "docs/evidence/signing/budget_vectors.json").read_text())["orders"] if r["mode"] == args.mode and r["kind"] == "FAK")
sell = next(r for r in rows if r["mode"] == args.mode and r["kind"] == "smoke" and r["fields"]["side"] == 1)
orders = [buy, sell]
fields = buy["fields"]
token, maker = fields["tokenId"], fields["maker"]
identity = dict(protocol_version=3, chain_id=137, exchange=buy["exchange"],
                signature_type=fields["signatureType"], maker=maker, signer=buy["authorizer"],
                builder=fields["builder"], metadata=fields["metadata"])
if args.mode == "session":
    identity["wallet_signer"] = "session_key"
credentials = json.loads((repo / "fixtures/discovery_auth.json").read_text())["credentials"]
credentials["address"] = identity["signer"]
pusd = "0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb"
positions = "0x006f54f7f9a22e0000cc2ab60031000000ae9fef"
topic = json.loads((repo / "fixtures/ctf_v2_receipts.json").read_text())["topic"]
block_time = int(time.time()) - 2


def word(n):
    return format(n, "064x")


def block(n):
    return dict(number=hex(n), hash="0x" + f"{n - 96:02x}" * 32,
                timestamp=hex(block_time))


transactions = {
    "0x" + "33" * 32: (0, 1_100_000, 2_750_000, 20_000),
    "0x" + "34" * 32: (0, 1_100_000, 2_750_000, 10_000),
    "0x" + "35" * 32: (1, 2_500_000, 5_000_000, 10_000),
}
early = next(iter(transactions))
received, errors, signatures = set(), [], []
allow_early = False
cycle = args.cursor_cycle
head = 99
counts = dict(post=0, get=0, pages=0, rpc=0, missing_receipts=0)
samples = {99: (10_000_000, 0), 100: (7_770_000, 5_500_000), 101: (10_260_000, 500_000)}
lock = threading.Lock()
servers, processes = [], []


def receipt(tx):
    index, cash, shares, fee = transactions[tx]
    row = orders[index]
    height = 100 + index
    data = "0x" + "".join(word(v) for v in (index, int(token), cash if index == 0 else shares,
                                           shares if index == 0 else cash, fee))
    data += fields["builder"][2:] + fields["metadata"][2:]
    return dict(transactionHash=tx, blockHash=block(height)["hash"], blockNumber=hex(height), status="0x1",
                logs=[dict(address=identity["exchange"], topics=[topic, row["order_digest"],
                    "0x" + maker[2:].rjust(64, "0"), "0x" + "00" * 12 + "66" * 20],
                    data=data, blockHash=block(height)["hash"], blockNumber=hex(height),
                    transactionHash=tx, logIndex="0x0", removed=False)])


def trade(tx):
    index, _, quantity, _ = transactions[tx]
    return dict(id="trade-" + tx[2:6], taker_order_id=orders[index]["order_digest"],
                asset_id=token, side="BUY" if index == 0 else "SELL", size="2.75" if index == 0 else "5",
                price="0.40" if index == 0 else "0.50", status="TRADE_STATUS_MINED", match_time="1700000000",
                owner=credentials["api_key"], maker_address=maker, trader_side="TAKER", transaction_hash=tx,
                maker_orders=[], unknown_secret="public-provider-canary")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, value):
        data = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def dispatch(self):
        global head
        data = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        path = urlsplit(self.path)
        if path.path == "/rpc":
            request = json.loads(data)
            method, params, number = request["method"], request["params"], request["id"]
            with lock:
                counts["rpc"] += 1
            if method == "eth_chainId":
                assert not params
                result = "0x89"
            elif method == "eth_getBlockByNumber":
                result = block(head if params[0] == "finalized" else int(params[0], 16))
            elif method == "eth_getTransactionReceipt":
                tx = params[0]
                assert tx in transactions
                if tx == early and not allow_early:
                    with lock:
                        counts["missing_receipts"] += 1
                    result = None
                else:
                    result = receipt(tx)
            else:
                selected = next(n for n in samples if block(n)["hash"] == params[1]["blockHash"])
                assert params[1]["requireCanonical"] is True
                if method == "eth_getCode":
                    assert params[0] == maker
                    result = "0x6000"
                else:
                    assert method == "eth_call"
                    call = params[0]
                    selector = call["data"][2:10]
                    if selector == "1626ba7e":
                        assert args.mode != "eoa" and call["to"] == maker and call["from"] == identity["exchange"]
                        raw = bytes.fromhex(call["data"][10:])
                        assert int.from_bytes(raw[32:64], "big") == 64
                        length = int.from_bytes(raw[64:96], "big")
                        assert length == (480 if args.mode == "session" else 317)
                        signatures.append("0x" + raw[96:96 + length].hex())
                        result = "0x1626ba7e" + "00" * 28
                    else:
                        assert selector in ("70a08231", "00fdd58e", "dd62ed3e", "e985e9c5")
                        cash = selector in ("70a08231", "dd62ed3e")
                        assert call["to"] == (pusd if cash else positions)
                        suffix = maker[2:].rjust(64, "0")
                        if selector in ("dd62ed3e", "e985e9c5"):
                            suffix += identity["exchange"][2:].rjust(64, "0")
                            value = 5_000_000 if cash else 1
                        else:
                            if not cash:
                                suffix += word(int(token))
                            value = samples[selected][0 if cash else 1]
                        assert call["data"] == "0x" + selector + suffix
                        result = "0x" + word(value)
            self.send(dict(jsonrpc="2.0", id=number, result=result))
            return
        timestamp = self.headers["POLY_TIMESTAMP"]
        signature = base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials["api_secret"]),
            (timestamp + self.command + path.path).encode() + data, hashlib.sha256).digest()).decode()
        assert hmac.compare_digest(signature, self.headers["POLY_SIGNATURE"])
        assert self.headers["POLY_ADDRESS"] == identity["signer"]
        assert self.headers["POLY_API_KEY"] == credentials["api_key"]
        assert self.headers["POLY_PASSPHRASE"] == credentials["passphrase"]
        assert abs(int(timestamp) - int(time.time())) <= 5
        if path.path == "/order":
            assert self.command == "POST"
            actual = json.loads(data)
            order_id = actual["order"]["salt"]
            row = orders[order_id - 1]
            assert actual == dict(row["envelope"], postOnly=False), actual
            assert order_id not in received
            received.add(order_id)
            head = 99 + order_id
            counts["post"] += 1
            signatures.extend([row["signature"], row["inner_signature"]])
            self.send(dict(success=True, orderID=row["order_digest"], status="DELAYED"))
        elif path.path.startswith("/data/order/"):
            index = next(i for i, row in enumerate(orders) if path.path.endswith(row["order_digest"]))
            assert index + 1 in received
            counts["get"] += 1
            self.send(dict(id=orders[index]["order_digest"], status="MATCHED", asset_id=token,
                side="BUY" if index == 0 else "SELL", price="0.43" if index == 0 else "0.44",
                original_size="5.1162" if index == 0 else "5", size_matched="5.5" if index == 0 else "5",
                expiration="0" if index == 0 else "2000000000", owner=credentials["api_key"], maker_address=maker,
                order_type="FAK" if index == 0 else "GTD"))
        else:
            assert self.command == "GET" and path.path == "/data/trades"
            query = parse_qs(path.query)
            assert query["maker_address"] == [maker] and query["asset_id"] == [token]
            cursor = query["next_cursor"][0]
            assert cursor in ("MA==", "MTAw")
            selected = [tx for tx, t in transactions.items() if t[0] + 1 in received and (tx == early) == (cursor == "MA==")]
            counts["pages"] += 1
            self.send(dict(limit=100, count=len(selected), data=[trade(tx) for tx in selected],
                           next_cursor="MTAw" if cursor == "MA==" else ("MA==" if cycle else "LTE=")))

    def handle_request(self):
        try:
            self.dispatch()
        except (BrokenPipeError, ConnectionResetError):
            pass  # Engine SIGKILL can interrupt an otherwise valid read.
        except Exception as error:
            errors.append(repr(error))
            self.send(dict(error="independent oracle rejected request"))

    do_GET = do_POST = do_DELETE = handle_request


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def server_bind(self):
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


with tempfile.TemporaryDirectory(prefix="pm-maintenance-", dir="/tmp") as directory:
    root = Path(directory)
    key_dir = root / "keys"
    key_dir.mkdir(mode=0o700)
    key = key_dir / "pm-signing-key"
    env = dict(os.environ, CREDENTIALS_DIRECTORY=str(key_dir))
    env.pop("PM_ENGINE_PAUSE_AT", None)
    sock = root / "ctl.sock"
    session = 1

    def install_key():
        key.write_text(buy["private_key"])
        key.chmod(0o600)

    def invoke(binary, *arguments):
        p = subprocess.run([str(binary), *map(str, arguments)], env=env, capture_output=True, text=True, timeout=15)
        assert not errors, errors
        assert p.returncode == 0, (arguments, p.stderr, p.stdout)
        return json.loads(p.stdout)

    def info():
        return invoke(ctl, "info", sock)["data"]

    def command(action, *tail):
        return invoke(ctl, action, sock, session, "maintenance-" + action, *tail)["data"]

    def wait(predicate):
        deadline = time.monotonic() + 25
        while True:
            state = info()
            if predicate(state):
                return state
            assert time.monotonic() < deadline, state
            time.sleep(0.025)

    def start():
        process_env = dict(env)
        if args.crash_at_execution_commit and session == 1:
            process_env["PM_ENGINE_PAUSE_AT"] = "after-execution-evidence-commit"
        p = subprocess.Popen([str(engine), "serve", str(root / "journal"), str(root / "service.json")], env=process_env,
                             text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        processes.append(p)
        with selectors.DefaultSelector() as selector:
            selector.register(p.stdout, selectors.EVENT_READ)
            assert selector.select(10), "service readiness deadline"
            line = p.stdout.readline()
        assert line, p.stderr.read()
        assert json.loads(line)["runtime"]["session"] == session
        return p

    def place(order_id):
        base = dict(id=order_id, salt=order_id, token=token, timestamp_ms=1700000000000, cash_fee_cap=100000)
        intent = dict(base, side="BUY", price="0.43", order_type="FAK", expiration=0,
                      buy_budget=dict(version=1, cash="2.20", tick="0.01")) if order_id == 1 else dict(base, side="SELL", price="0.44", size="5", order_type="GTD", expiration=2000000000)
        path = root / "input.json"
        path.write_text(json.dumps(intent))
        deadline = time.monotonic() + 15
        while True:
            p = subprocess.run([str(ctl), "place", str(sock), str(session), "place-" + str(order_id), str(path)],
                               env=env, capture_output=True, text=True, timeout=15)
            assert not errors, errors
            response = json.loads(p.stdout)
            if response["ok"]:
                return response["data"]
            # Only explicit pre-admission rejections can be tried again, never a timeout.
            assert response["code"] in ("account-placement-held", "order-risk-or-policy-rejected", "maintenance-scan-stale"), response
            assert time.monotonic() < deadline, response
            time.sleep(0.1)

    try:
        origins = []
        for _ in range(3):
            server = Server(("127.0.0.1", 0), Handler)
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            servers.append((server, thread))
            origins.append("http://127.0.0.1:" + str(server.server_port))
        install_key()
        (root / "identity.json").write_text(json.dumps(identity))
        (root / "api.json").write_text(json.dumps(credentials))
        (root / "api.json").chmod(0o600)
        (root / "clob.json").write_text(json.dumps(dict(endpoint=origins[0], credentials_file="api.json")))
        (root / "service.json").write_text(json.dumps(dict(version=1, socket="ctl.sock", poll_ms=100,
            transport=dict(kind="clob", config="clob.json"), maintenance=dict(version=1, providers=[u + "/rpc" for u in origins[1:]],
            balances_ms=250, authorizations_ms=1000, discovery_ms=750, receipt_ms=100))))
        invoke(engine, "init-clob", root / "journal", 10000000, token, root / "identity.json", root / "clob.json")
        service = start()
        wait(lambda s: s["authorizations"]["gate"] == "Checked")
        command("resume", "review-buy")
        place(1)
        key.unlink()
        if cycle:
            wait(lambda s: s["orders"][0]["discovery_error"] == "trade-scan-cycle-or-page-bound")
            assert counts["post"] == 1
            cycle = False
        if args.crash_at_execution_commit:
            with selectors.DefaultSelector() as selector:
                selector.register(service.stdout, selectors.EVENT_READ)
                assert selector.select(10), "execution commit checkpoint deadline"
                assert service.stdout.readline().strip() == "CHECKPOINT after-execution-evidence-commit"
            service.kill()
            assert service.wait(5) == -9
            partial = invoke(engine, "info", root / "journal")
        else:
            partial = wait(lambda s: s["inventory_micros"] == 2_750_000)
        assert partial["cash_micros"] == 8_890_000 and partial["financial_pending"]
        assert partial["orders"][0]["held"] > 0 and counts["missing_receipts"] > 0
        if not args.crash_at_execution_commit:
            command("pause", "missing earlier receipt")
            service.kill()
            assert service.wait(5) == -9
        session = 2
        service = start()
        assert info()["runtime"]["paused"]
        allow_early = True
        bought = wait(lambda s: s["inventory_micros"] == 5_500_000 and s["funds_qualified"])
        assert bought["cash_micros"] == 7_770_000 and counts["post"] == 1
        assert bought["cash_fees_micros"] == 30_000
        install_key()
        wait(lambda s: s["authorizations"]["gate"] == "Checked" and not s["financial_pending"])
        command("resume", "review-sell")
        place(2)
        final = wait(lambda s: s["cash_micros"] == 10_260_000 and s["inventory_micros"] == 500_000
                     and s["authorizations"]["gate"] == "Checked" and not s["financial_pending"])
        assert final["cash_fees_micros"] == 40_000 and not final["alarm"]
        time.sleep(1.8)
        again = info()
        assert (again["cash_micros"], again["inventory_micros"], again["cash_fees_micros"]) == (10_260_000, 500_000, 40_000)
        assert counts["post"] == 2
        command("shutdown", "automatic accounting complete")
        assert service.wait(12) == 0
        offline = invoke(engine, "info", root / "journal")
        compatibility = None
        if args.previous_binary:
            previous = args.previous_binary.resolve()
            journal_hashes = {str(p.relative_to(root / "journal")): hashlib.sha256(p.read_bytes()).hexdigest()
                              for p in (root / "journal").rglob("*.pmj")}
            assert invoke(previous, "info", root / "journal") == offline
            assert journal_hashes == {str(p.relative_to(root / "journal")): hashlib.sha256(p.read_bytes()).hexdigest()
                                      for p in (root / "journal").rglob("*.pmj")}
            compatibility = dict(binary_sha256=hashlib.sha256(previous.read_bytes()).hexdigest(),
                                 replay_identical=True, journal_unchanged=True)
        durable = b"".join(p.read_bytes() for p in (root / "journal").rglob("*") if p.is_file())
        for canary in [buy["private_key"], credentials["api_key"], credentials["api_secret"], credentials["passphrase"], *signatures]:
            assert canary.encode() not in durable
        for server, thread in servers:
            server.shutdown(); server.server_close(); thread.join(3)
        servers.clear()
        assert invoke(engine, "info", root / "journal") == offline
        print(json.dumps(dict(mode=args.mode, live=False, execution_commit_crash=args.crash_at_execution_commit, cursor_cycle_recovered=args.cursor_cycle, binary_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
            previous_binary=compatibility,
            counts=counts, sessions=2, cash_micros=10_260_000, inventory_micros=500_000, cash_fees_micros=40_000,
            later_receipt_booked_first=True, keyless_receipt_recovery=True, duplicate_receipts_idempotent=True,
            sdk_order_bytes_verified=True, credential_canaries_absent=True, offline_replay_identical=True), indent=2))
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.kill()
            process.wait(5)
        for server, thread in servers:
            server.shutdown(); server.server_close(); thread.join(3)
