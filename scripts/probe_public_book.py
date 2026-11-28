#!/usr/bin/env python3
"""Read a public book through the Rust service; synthetic account, zero order commands."""
import argparse
import datetime
import hashlib
import json
import queue
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path)
parser.add_argument("--proxy", help="explicit numeric-loopback HTTP proxy for the Rust reader")
parser.add_argument("--observe-seconds", type=int, default=15)
parser.add_argument("--capture-dir", type=Path, help="new directory for public metadata and replay journal")
args = parser.parse_args()
assert 0 <= args.observe_seconds <= 300
repo = Path(__file__).resolve().parents[1]
engine = args.binary.resolve() if args.binary else repo / "target/release/pm-engine"
ctl = engine.with_name("pm-ctl")
url = "https://gamma-api.polymarket.com/markets?active=true&closed=false&limit=1&order=volume24hr&ascending=false"


def run(binary, *arguments):
    p = subprocess.run([str(binary), *map(str, arguments)], capture_output=True, text=True, timeout=15)
    assert p.returncode == 0, (arguments, p.stderr, p.stdout)
    return json.loads(p.stdout)


with tempfile.TemporaryDirectory(prefix="pm-public-book-") as directory:
    root = Path(directory)
    root.chmod(0o700)
    raw = urllib.request.urlopen(url, timeout=15).read(1_048_577)
    assert len(raw) <= 1_048_576
    market = json.loads(raw)[0]
    assert market["active"] and not market["closed"]
    field = {"v1": "clobTokenIds", "v2": "positionIds"}[market["version"]]
    assets = market[field]
    if isinstance(assets, str):
        assets = json.loads(assets)
    asset = assets[0]
    assert isinstance(asset, str) and asset.isdigit()
    journal, config, sock = root / "journal", root / "service.json", root / "ctl.sock"
    config.write_text(json.dumps(dict(version=1, socket="ctl.sock", poll_ms=1000,
        transport=dict(kind="mock", address="127.0.0.1:9"),
        book_feed=dict(version=1, endpoint="wss://ws-subscriptions-clob.polymarket.com/ws/market",
                       condition_id=market["conditionId"], proxy=args.proxy))))
    run(engine, "init", journal, 10_000_000, asset)
    process = subprocess.Popen([str(engine), "serve", str(journal), str(config)],
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    lines = queue.Queue()

    def consume():
        for line in process.stdout:
            lines.put(line)
        lines.put(None)

    threading.Thread(target=consume, daemon=True).start()
    try:
        ready = lines.get(timeout=10)
        assert ready, process.stderr.read()
        assert json.loads(ready)["runtime"]["paused"]
        deadline = time.monotonic() + 18
        samples = []
        first_live = None
        book_faults, sequences = set(), {}
        while True:
            state = run(ctl, "info", sock)["data"]
            samples.append(state["book_stream"])
            current_book = state["book_feed"]["historical"]["book"]
            sequences[current_book["generation"]] = current_book["sequence"]
            if current_book["fault"]:
                book_faults.add(current_book["fault"])
            assert state["runtime"]["paused"] and state["orders"] == []
            assert state["cash_micros"] == 10_000_000
            if state["book_stream"]["live"] and first_live is None:
                first_live = time.monotonic()
                deadline = first_live + args.observe_seconds
            if time.monotonic() >= deadline:
                break
            time.sleep(0.1)
        observed = state["book_feed"]["historical"]
        assert state["orders"] == [] and state["cash_micros"] == 10_000_000
        stopped = run(ctl, "shutdown", sock, 1, "public-book-stop", "public read complete")["data"]
        assert process.wait(6) == 0
        offline = run(engine, "info", journal)
        assert offline["book_feed"]["historical"] == stopped["book_feed"]["historical"]
        if args.capture_dir:
            args.capture_dir.mkdir(parents=True, exist_ok=False)
            (args.capture_dir / "metadata.json").write_bytes(raw)
            shutil.copytree(journal, args.capture_dir / "journal")
        print(json.dumps(dict(captured_at=datetime.datetime.now(datetime.timezone.utc).isoformat(),
            public_network=True, live_orders=0, service_order_route="numeric loopback mock",
            stream_route="explicit local CONNECT proxy" if args.proxy else "direct",
            runtime_remained_paused=True, engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
            market_source=url, market_source_sha256=hashlib.sha256(raw).hexdigest(),
            market_id=market["id"], market_version=market["version"], instrument=asset,
            source_condition=market["conditionId"], live_book_observed=first_live is not None,
            seconds_after_first_live=round(time.monotonic()-first_live, 2) if first_live else 0,
            sampled_frames_by_generation=sequences, observed_book_faults=sorted(book_faults),
            stream=state["book_stream"], historical=observed, offline_replay_identical=True,
            observed_faults=sorted({s["connection"]["fault"] for s in samples
                                   if s["connection"]["fault"]})), indent=2))
    finally:
        if process.poll() is None:
            process.kill()
        process.wait(5)
