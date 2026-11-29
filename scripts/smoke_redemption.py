#!/usr/bin/env python3
"""Independent read-only RPC import, SIGKILL commit boundaries and legacy refusal.

Synthetic signed holdings are seeded by the pinned owner test executable. The
production CLI fetches both RPC witnesses itself; no transaction is submitted.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import selectors
import shutil
import signal
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("--binary", type=Path, required=True)
p.add_argument("--seed-test", type=Path, required=True)
p.add_argument("--legacy-binary", type=Path, required=True)
p.add_argument("--output", type=Path, required=True)
a = p.parse_args()
for name in ("binary", "seed_test", "legacy_binary", "output"):
    setattr(a, name, getattr(a, name).resolve())
env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
env.pop("PM_ENGINE_PAUSE_AT", None)
env.pop("CREDENTIALS_DIRECTORY", None)
evidence = None
changed = False
errors, calls = [], []

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def journal(path):
    return digest(path / "seg-00000000000000000001.pmj")

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            n = int(self.headers["Content-Length"])
            assert 0 < n < 2048 and self.path == "/"
            req = json.loads(self.rfile.read(n))
            fields = {1: ("eth_chainId", "chain", []),
                      2: ("eth_getTransactionReceipt", "receipt", ["0x" + "77" * 32]),
                      3: ("eth_getBlockByNumber", "finalized", ["finalized", False]),
                      4: ("eth_getBlockByNumber", "canonical", ["0xc8", False])}
            method, field, params = fields[req["id"]]
            assert req["jsonrpc"] == "2.0" and req["method"] == method and req["params"] == params
            calls.append((self.server.number, method, params))
            body = evidence["readings"][self.server.number][field]
            if changed:
                body = body.replace("88" * 32, "aa" * 32)
            body = body.encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except Exception as error:
            errors.append(repr(error))
            self.send_error(500)

def command(binary, *args, ok=True):
    result = subprocess.run([str(binary), *map(str, args)], env=env, capture_output=True,
                            text=True, timeout=60)
    if ok:
        assert result.returncode == 0, (args, result.stderr)
    else:
        assert result.returncode != 0, args
    return result

def info(path):
    result = command(a.binary, "info", path)
    value = json.loads(result.stdout)
    assert value["live_placement_qualified"] is False
    return value, result.stdout

def import_receipt(path, providers, checkpoint=None):
    args = [str(a.binary), "redeem-receipt", str(path), "0x" + "77" * 32, str(providers)]
    if checkpoint is None:
        return command(a.binary, *args[1:])
    log = path.parent / (path.name + ".stderr")
    with log.open("w") as stderr:
        process = subprocess.Popen(args, env=dict(env, PM_ENGINE_PAUSE_AT=checkpoint),
                                   stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ)
                deadline = time.monotonic() + 25
                observed = False
                while time.monotonic() < deadline:
                    if selector.select(0.5):
                        line = process.stdout.readline()
                        if line == f"CHECKPOINT {checkpoint}\n".encode():
                            observed = True
                            break
                        if not line:
                            break
                assert observed, (checkpoint, process.poll(), log.read_text())
            os.killpg(process.pid, signal.SIGKILL)
            assert process.wait(timeout=10) == -signal.SIGKILL
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=10)
            process.stdout.close()

report = dict(version=1, scenario="external-router-redemption", platform=platform.platform(),
              binary_sha256=digest(a.binary), seed_sha256=digest(a.seed_test),
              legacy_sha256=digest(a.legacy_binary), production_qualified=False)
servers = []
try:
    for index in range(2):
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.number = index
        threading.Thread(target=server.serve_forever, daemon=True).start()
        servers.append(server)
    providers = [f"http://127.0.0.1:{s.server_port}" for s in servers]
    with tempfile.TemporaryDirectory(prefix="pm-redemption-") as temp:
        root = Path(temp).resolve()
        seed = root / "seed"
        provider_file = root / "providers.json"
        provider_file.write_text(json.dumps(dict(providers=providers)))
        result = subprocess.run([str(a.seed_test), "--exact", "engine::tests::redemptions::generate_redemption_seed",
                                 "--ignored", "--nocapture"],
                                env=dict(env, PM_REDEMPTION_SEED_DIR=str(seed),
                                         PM_REDEMPTION_PROVIDERS=json.dumps(providers)),
                                capture_output=True, text=True, timeout=60)
        assert result.returncode == 0, result.stdout + result.stderr
        evidence = json.loads(seed.with_suffix(".redemption.json").read_text())
        before, _ = info(seed)
        assert before["cash_micros"] == 6_752_000
        assert before["cash_fees_micros"] == 48_000
        assert before["inventory_micros"] == 5_000_000
        old_prefix = command(a.legacy_binary, "info", seed)
        assert json.loads(old_prefix.stdout)["cash_micros"] == 6_752_000
        report["legacy_prefix_accepted"] = True
        results = []
        for name, hook in [("normal", None), ("before", "before-redemption-commit"),
                           ("after", "after-redemption-commit")]:
            path = root / name
            shutil.copytree(seed, path)
            started = time.monotonic()
            import_receipt(path, provider_file, hook)
            state, first = info(path)
            expected_cash = 6_752_000 if name == "before" else 10_418_666
            assert state["cash_micros"] == expected_cash, state
            if name == "before":
                assert "redemptions" not in state
                import_receipt(path, provider_file)
                state, first = info(path)
            assert state["cash_micros"] == 10_418_666 and state["inventory_micros"] == 0
            assert state["cash_fees_micros"] == 48_000 and len(state["redemptions"]) == 1
            assert state["redemptions"][0]["cash_micros"] == 3_666_666
            assert len(state["redemptions"][0]["positions"]) == 2
            assert all(row["inventory_micros"] == 0 for row in state["instruments"])
            assert state["ledger_available_cash_micros"] == 10_418_666
            assert state["available_cash_micros"] <= 6_752_000
            final_hash = journal(path)
            import_receipt(path, provider_file)
            assert journal(path) == final_hash
            assert info(path)[1] == first
            assert command(a.binary, "auto-resimulate", path).stdout == first
            legacy = command(a.legacy_binary, "info", path, ok=False)
            assert "ReconcileRecord" in legacy.stderr and journal(path) == final_hash
            changed = True
            rejected = command(a.binary, "redeem-receipt", path, "0x" + "77" * 32, provider_file, ok=False)
            changed = False
            assert "changed finalized evidence" in rejected.stderr
            assert journal(path) == final_hash and info(path)[1] == first
            results.append(dict(case=name, recovered_cash_micros=expected_cash,
                                final_cash_micros=state["cash_micros"], journal_sha256=final_hash,
                                elapsed_s=round(time.monotonic() - started, 3),
                                duplicate_unchanged=True, conflicting_anchor_rejected=True,
                                offline_replay_equal=True, legacy_refused_new_record=True))
            print(f"{name}: exact cash, duplicate, offline replay and legacy refusal passed", flush=True)
        report["cases"] = results
    assert not errors, errors
    assert len(calls) == 80 and {c[0] for c in calls} == {0, 1}, calls
    report.update(status="passed", rpc_reads=len(calls), submitted_transactions=0,
                  venue_order_requests=0)
finally:
    for server in servers:
        server.shutdown()
        server.server_close()
    report["rpc_errors"] = errors
    a.output.parent.mkdir(parents=True, exist_ok=True)
    a.output.write_text(json.dumps(report, indent=2) + "\n")
