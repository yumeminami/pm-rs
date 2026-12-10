#!/usr/bin/env python3
"""Run the WVM owner on public BTC5 feeds with a local V3 exchange and paper funds."""
import argparse
from contextlib import ExitStack
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import threading
import time
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
API_KEY = "pm-mock-test-credential"


def json_file(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")
    return path


def terminate(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def local_origin(server):
    return f"http://127.0.0.1:{server.server_port}"


def serve(stack, handler):
    server = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), handler))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    stack.callback(server.shutdown)
    return local_origin(server)


def simulated_rpc(method, params, cash):
    if method == "eth_chainId":
        return "0x89"
    if method == "eth_getBlockByNumber":
        number = int(time.time()) // 2 - 8 if params[0] == "finalized" else int(params[0], 16)
        return {"number": hex(number), "hash": f"0x{number:064x}", "timestamp": hex(number * 2)}
    if method == "eth_getCode":
        return "0x6000"
    if method == "eth_call":
        selector = params[0]["data"][:10]
        if selector == "0x1626ba7e":
            return "0x1626ba7e" + "00" * 28
        value = {
            "0x70a08231": cash,
            "0xdd62ed3e": cash,
            "0x00fdd58e": 0,
            "0xe985e9c5": 1,
        }[selector]
        return f"0x{value:064x}"
    raise ValueError("unexpected RPC method")


def loopback_handler(mock_port, cash):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def respond(self, value, status=200, encode=True):
            body = json.dumps(value).encode() if encode else value
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def dispatch(self):
            received_ns = time.time_ns()
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 <= length <= 65_536:
                self.respond({"error": "request size"}, 400)
                return
            path = urlsplit(self.path).path
            body = self.rfile.read(length)
            if (self.command, path) == ("POST", "/rpc"):
                try:
                    call = json.loads(body)
                    result = simulated_rpc(call["method"], call.get("params", []), cash)
                    self.respond({"jsonrpc": "2.0", "id": call["id"], "result": result})
                except (KeyError, TypeError, ValueError, IndexError):
                    self.respond({"error": "unsupported shadow RPC request"}, 400)
            elif (self.command, path) == ("GET", "/time"):
                self.respond(int(time.time()))
            elif self.headers.get("POLY_API_KEY") != API_KEY:
                self.respond({"error": "shadow credential"}, 401)
            elif (self.command, path) == ("GET", "/auth/ban-status/closed-only"):
                self.respond({"closed_only": False})
            elif (self.command, path) == ("GET", "/data/trades"):
                self.respond({"data": [], "limit": 100, "count": 0, "next_cursor": "LTE="})
            elif (self.command, path) == ("POST", "/v1/heartbeats"):
                self.respond({"heartbeat_id": "wvm-shadow"})
            elif (self.command, path) in {("POST", "/order"), ("DELETE", "/order"), ("GET", "/data/orders")} or (
                self.command == "GET" and path.startswith("/data/order/0x")
            ):
                connection = HTTPConnection("127.0.0.1", mock_port, timeout=2)
                try:
                    connection.request(self.command, path, body, {"POLY-API-KEY": API_KEY})
                    reply = connection.getresponse()
                    response = reply.read()
                    if self.command == "POST" and path == "/order" and reply.status == 200:
                        print(json.dumps({"event": "shadow_venue_post", "received_ns": received_ns,
                                          "order_hash": json.loads(response).get("orderID")}), flush=True)
                    self.respond(response, reply.status, encode=False)
                except OSError:
                    self.respond({"error": "shadow venue unavailable"}, 502)
                finally:
                    connection.close()
            else:
                self.respond({"error": "unsupported shadow request"}, 404)

        do_GET = do_POST = do_DELETE = dispatch

    return Handler


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", required=True, type=Path)
    parser.add_argument("--mock", required=True, type=Path)
    parser.add_argument("--run-dir", required=True, type=Path)
    parser.add_argument("--strategy", type=Path, default=ROOT / "examples/wvm-btc5-strategy.json")
    parser.add_argument("--windows", type=int, choices=range(5, 11), default=5)
    parser.add_argument("--cash-micros", type=int, default=100_000_000)
    parser.add_argument("--window-loss-micros", type=int)
    parser.add_argument("--cumulative-loss-micros", type=int)
    parser.add_argument("--start-s", type=int)
    parser.add_argument("--manager-book-socket", type=Path, help="Unix socket of the shared execution-depth Manager")
    parser.add_argument("--feed-proxy", help="Explicit numeric-loopback HTTP CONNECT proxy for public feeds")
    args = parser.parse_args()
    if not 5_000_000 <= args.cash_micros <= 200_000_000:
        parser.error("shadow cash must be $5 to $200")
    cumulative_loss = args.cash_micros if args.cumulative_loss_micros is None else args.cumulative_loss_micros
    window_loss = min(cumulative_loss, 100_000_000) if args.window_loss_micros is None else args.window_loss_micros
    if not 0 < window_loss <= min(cumulative_loss, 100_000_000) or cumulative_loss > args.cash_micros:
        parser.error("loss limits must satisfy 0 < window <= cumulative <= cash and window <= $100")
    now = int(time.time())
    start = args.start_s or ((now + 85) // 300 + 1) * 300
    if start % 300 or not now + 60 <= start <= now + 600:
        parser.error("start must be a five-minute boundary 60–600 seconds ahead")

    # Use the repository's public V3 test signer only.
    vector = next(
        row for row in json.loads((ROOT / "docs/evidence/signing/v3_vectors.json").read_text())["rows"]
        if row["mode"] == "owner" and row["kind"] == "smoke"
    )
    fields = vector["fields"]
    os.umask(0o077)
    work = args.run_dir.resolve()
    work.mkdir(mode=0o700)
    with ExitStack() as stack:
        mock = subprocess.Popen([
            str(args.mock.resolve()), "--init", "--bind", "127.0.0.1:0",
            "--state", str(work / "mock.state"), "--log", str(work / "mock.audit"),
            "--signing-version", "3", "--exchange", vector["exchange"],
        ], stdout=subprocess.PIPE, text=True)
        stack.callback(terminate, mock)
        if not select.select([mock.stdout], [], [], 5)[0]:
            raise RuntimeError("mock exchange did not start")
        host, separator, port = mock.stdout.readline().strip().rpartition(":")
        if host != "127.0.0.1" or not separator:
            raise RuntimeError("mock exchange is not listening on loopback")
        handler = loopback_handler(int(port), args.cash_micros)
        primary, second = serve(stack, handler), serve(stack, handler)

        identity = json_file(work / "identity.json", {
            "protocol_version": 3, "chain_id": 137, "exchange": vector["exchange"],
            "signature_type": 3, "maker": fields["maker"], "signer": vector["authorizer"],
            "metadata": fields["metadata"], "builder": fields["builder"],
        })
        key_dir = work / "credentials"
        key_dir.mkdir()
        (key_dir / "pm-signing-key").write_text(vector["private_key"] + "\n")
        json_file(work / "clob-api.json", {
            "api_key": API_KEY, "api_secret": "dGVzdC1zaGFkb3ctY3JlZGVudGlhbA==",
            "passphrase": "shadow-only", "address": vector["authorizer"],
        })
        clob = json_file(work / "clob.json", {"endpoint": primary, "credentials_file": "clob-api.json"})
        sources = {
            "version": 1, "markets": [], "shared_btc5_books": True,
            "cycle": {
                "gamma_origin": "https://gamma-api.polymarket.com",
                "data_origin": "https://data-api.polymarket.com",
                "market_endpoint": "wss://ws-subscriptions-clob.polymarket.com/ws/market",
                "btc5_fixed_cent_grid": True, "wvm_safe_order_salt": True,
                "wvm_proven_post_rejections": True, "wvm_presign_slots": True,
                "quote_delay_s": 0, "quote_cutoff_s": 30, "settlement_delay_ms": 1000,
                "btc5_trial_start_s": start,
                "wvm_btc5": {"window_count": args.windows, "total_cost_micros": args.cash_micros,
                             "window_loss_micros": window_loss,
                             "cumulative_loss_micros": cumulative_loss},
            },
        }
        if args.manager_book_socket:
            sources["manager_book_socket"] = str(args.manager_book_socket.resolve())
        if args.feed_proxy:
            sources["reference_proxy"] = args.feed_proxy
            sources["cycle"]["market_proxy"] = args.feed_proxy
            sources["cycle"]["lifecycle_proxy"] = args.feed_proxy
        source_file = json_file(work / "sources.json", sources)
        service = json_file(work / "service.json", {
            "version": 1, "socket": "control.sock", "poll_ms": 100,
            "transport": {"kind": "clob", "config": "clob.json"},
            "maintenance": {
                "version": 1, "providers": [primary + "/rpc", second + "/rpc"],
                "parallel_authorizations": True, "market_retirement": True,
                "balances_ms": 25_000, "balance_confirmation_ms": 1_200,
                "authorizations_ms": 1_200, "discovery_ms": 8_000, "receipt_ms": 200,
            },
            "strategy_sources": sources,
        })
        engine = str(args.engine.resolve())
        strategy = json_file(work / "wvm-strategy.json", json.loads(args.strategy.read_text()))
        config = subprocess.check_output([
            engine, "wvm-btc5-shadow-strategy", str(strategy), str(args.cash_micros),
        ], text=True, timeout=5)
        strategy_file = json_file(work / "strategy.json", json.loads(config))
        journal = work / "journal"
        env = {**os.environ, "CREDENTIALS_DIRECTORY": str(key_dir)}
        env.pop("NOTIFY_SOCKET", None)
        env.pop("STATE_DIRECTORY", None)
        subprocess.run([
            engine, "auto-cycle-init", str(journal), str(strategy_file), str(source_file),
            str(identity), str(clob),
        ], env=env, check=True, timeout=90)
        shadow = subprocess.Popen([
            engine, "serve-wvm-btc5-shadow", str(journal), str(service), str(strategy),
        ], env=env)
        stack.callback(terminate, shadow)
        # Keep the mock CLOB and RPC servers available while the Rust owner
        # finishes the current window and reconciles outstanding orders.
        def request_window_stop(_signum, _frame):
            if shadow.poll() is None:
                shadow.send_signal(signal.SIGUSR1)

        previous = {sig: signal.signal(sig, request_window_stop)
                    for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGUSR1)}
        try:
            return shadow.wait()
        finally:
            for sig, handler in previous.items():
                signal.signal(sig, handler)


def interrupt(_signum, _frame):
    raise KeyboardInterrupt


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupt)
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        raise SystemExit(130)
