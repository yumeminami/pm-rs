#!/usr/bin/env python3
"""Default-release service, operator CLI, SIGKILL and persistent STOP smoke.

Python stdlib only; independent loopback venue and public fixture orders only.
No live network, credentials or account funds.
"""
import argparse
import fcntl
import hashlib
import json
import os
import selectors
import socket
import subprocess
import tempfile
import time
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path)
args = parser.parse_args()
repo = Path(__file__).resolve().parents[1]
engine = args.binary.resolve() if args.binary else repo / "target/release/pm-engine"
ctl = engine.with_name("pm-ctl")
mock = engine.with_name("pm-mock-exchange")
env = dict(os.environ)
env.pop("PM_ENGINE_PAUSE_AT", None)
env.pop("CREDENTIALS_DIRECTORY", None)
processes = []


def run(binary, *arguments, success=True):
    p = subprocess.run([str(binary), *map(str, arguments)], capture_output=True,
                       text=True, env=env, timeout=12)
    assert (p.returncode == 0) == success, (arguments, p.returncode, p.stderr)
    return json.loads(p.stdout) if p.stdout else None


def spawn(binary, *arguments):
    p = subprocess.Popen([str(binary), *map(str, arguments)], stdout=subprocess.PIPE,
                         stderr=subprocess.PIPE, text=True, env=env)
    processes.append(p)
    with selectors.DefaultSelector() as selector:
        selector.register(p.stdout, selectors.EVENT_READ)
        assert selector.select(10), "child readiness timeout"
        first = p.stdout.readline().strip()
    assert first, p.stderr.read()
    return p, first


try:
    # Short private paths also fit Darwin's Unix socket pathname bound.
    with tempfile.TemporaryDirectory(prefix="pm-runtime-", dir="/tmp") as directory:
        root = Path(directory)
        journal = root / "journal"
        sock = root / "ctl.sock"
        venue_log = root / "venue.log"
        venue, address = spawn(mock, "--bind", "127.0.0.1:0", "--state", root / "venue",
                               "--log", venue_log, "--init")
        run(engine, "init", journal, 10_000_000, 1234)
        config = root / "service.json"
        config.write_text(json.dumps(dict(version=1, socket="ctl.sock", poll_ms=100,
                                          transport=dict(kind="mock", address=address))))

        def start(session):
            p, ready = spawn(engine, "serve", journal, config)
            state = json.loads(ready)["runtime"]
            assert state["session"] == session and state["paused"]
            assert sock.stat().st_mode & 0o777 == 0o600
            return p

        def command(action, session, *tail, success=True):
            return run(ctl, action, sock, session, "smoke-" + action, *tail, success=success)

        def info():
            response = run(ctl, "info", sock)
            assert response["ok"]
            return response["data"]

        def counts():
            lines = venue_log.read_text().splitlines() if venue_log.exists() else []
            return {method.lower(): sum(line.startswith("ATTEMPT\t" + method + "\t")
                                        for line in lines) for method in ("POST", "GET", "DELETE")}

        def wait(predicate):
            deadline = time.monotonic() + 10
            while True:
                state = info()
                if predicate(state):
                    return state
                assert time.monotonic() < deadline, state
                time.sleep(0.025)

        service = start(1)
        source = repo / "examples/loopback-buy.json"
        assert command("place", 1, source, success=False)["code"] == "runtime-paused"
        command("resume", 1, "review-1")
        assert command("place", 1, source)["ok"]
        assert command("place", 1, source, success=False)["code"] == "duplicate-intent"
        state = wait(lambda s: counts()["get"] > 0)
        assert state["available_cash_micros"] == 7_800_000
        command("pause", 1, "operator pause")
        assert command("resume", 99, "stale", success=False)["code"] == "stale-session"
        service.kill()
        assert service.wait(5) == -9
        run(engine, "place", journal, address, source, success=False)
        service = start(2)
        command("cancel-all", 2)
        state = wait(lambda s: not s["runtime"]["cancel_all"])
        assert state["orders"][0]["state"] == "Canceled"
        assert state["available_cash_micros"] == state["cash_micros"] == 10_000_000
        assert state["runtime"]["paused"]
        # Oversized declared frames are rejected before allocating their bodies.
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(3)
            client.connect(str(sock))
            client.sendall(b"\xff\xff\xff\xff")
            assert client.recv(1) == b""
        assert info()["orders"] == state["orders"]
        command("resume", 2, "review-2")
        # An independent process holds the same shared lock as a socket poll.
        # STOP publication must wait, then succeed after that write guard drops.
        with (root / "STOP.lock").open("r+b") as guard:
            fcntl.flock(guard, fcntl.LOCK_SH)
            publish = subprocess.Popen([str(ctl), "stop", str(root), "incident-1",
                                        "release smoke stop"], stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True, env=env)
            processes.append(publish)
            time.sleep(0.1)
            assert publish.poll() is None and not (root / "STOP").exists()
            fcntl.flock(guard, fcntl.LOCK_UN)
        output, error = publish.communicate(timeout=3)
        assert publish.returncode == 0, error
        stop = json.loads(output)
        assert stop == dict(latched=True, stop_id="incident-1", orders_canceled=False)
        assert service.wait(5) == 78
        before = (journal / "seg-00000000000000000001.pmj").read_bytes()
        p = subprocess.run([str(engine), "place-clob", str(journal), "missing", "missing"],
                           capture_output=True, env=env, timeout=5)
        assert p.returncode == 78
        assert (journal / "seg-00000000000000000001.pmj").read_bytes() == before
        run(ctl, "clear-stop", root, "stale", "review-3", success=False)
        run(ctl, "clear-stop", root, "incident-1", "review-3")
        service = start(3)
        assert info()["runtime"]["paused"]
        command("shutdown", 3, "smoke complete")
        assert service.wait(5) == 0
        assert not sock.exists()
        final = run(engine, "info", journal)
        assert not final["service_active"] and final["runtime"]["paused"]
        calls = counts()
        assert calls["post"] == 1 and calls["delete"] == 1 and calls["get"] >= 2, calls
        print(json.dumps(dict(live=False, calls=calls, sessions=3, cross_process_write_fence=True,
                              cash_micros=final["cash_micros"], held=final["orders"][0]["held"],
                              stop_exit=78, binaries={p.name: dict(bytes=p.stat().st_size,
                                  sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in (engine, ctl, mock)}), indent=2))
finally:
    for process in reversed(processes):
        if process.poll() is None:
            process.kill()
        process.wait(timeout=5)
