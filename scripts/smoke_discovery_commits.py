#!/usr/bin/env python3
"""Measure bounded scan publication, then kill real owners around group sync."""
import argparse
import hashlib
import json
import os
import platform
import selectors
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("--binary", type=Path, required=True)
p.add_argument("--tests", type=Path, required=True)
p.add_argument("--legacy-binary", type=Path, required=True)
p.add_argument("--output", type=Path, required=True)
a = p.parse_args()
for key in ("binary", "tests", "legacy_binary", "output"):
    setattr(a, key, getattr(a, key).resolve())
if a.output.exists():
    p.error("output must be new")
a.output.parent.mkdir(parents=True, exist_ok=True)
env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
for key in ("PM_ENGINE_PAUSE_AT", "CREDENTIALS_DIRECTORY", "RUST_TEST_THREADS"):
    env.pop(key, None)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(binary, *args, extra=None):
    result = subprocess.run([str(binary), *map(str, args)], env=dict(env, **(extra or {})),
                            capture_output=True, text=True, timeout=90)
    assert result.returncode == 0, (args, result.stdout, result.stderr)
    return result.stdout


def snapshot(path):
    text = run(a.binary, "info", path)
    state = json.loads(text)
    assert state["cash_micros"] == 10_000_000 and state["inventory_micros"] == 0
    assert state["cash_fees_micros"] == 0 and state["live_placement_qualified"] is False
    assert len(state["orders"]) == 33 and sum(o["held"] for o in state["orders"]) == 145_200
    assert state["financial_pending"] is True
    return state, text


fixture = "engine::maintenance::tests::commits::discovery_batch_process_fixture"


def apply(path, hook=None):
    extra = dict(PM_DISCOVERY_BATCH_DIR=str(path), PM_DISCOVERY_BATCH_MODE="apply")
    args = [str(a.tests), "--exact", fixture, "--ignored", "--nocapture", "--test-threads=1"]
    if hook is None:
        run(a.tests, *args[1:], extra=extra)
        return
    stderr_path = path.parent / (path.name + ".stderr")
    with stderr_path.open("w") as stderr:
        proc = subprocess.Popen(args, env=dict(env, **extra, PM_ENGINE_PAUSE_AT=hook),
                                stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
        try:
            # A Rust harness can write its test-name prefix without a newline.
            # Never let readline defeat the hook watchdog on that partial line.
            os.set_blocking(proc.stdout.fileno(), False)
            with selectors.DefaultSelector() as selector:
                selector.register(proc.stdout, selectors.EVENT_READ)
                deadline, output = time.monotonic() + 25, bytearray()
                marker = f"CHECKPOINT {hook}\n".encode()
                while marker not in output and time.monotonic() < deadline:
                    if not selector.select(0.5):
                        continue
                    try:
                        chunk = os.read(proc.stdout.fileno(), 65536)
                    except BlockingIOError:
                        continue
                    if not chunk:
                        break
                    output.extend(chunk)
                    assert len(output) <= 65536, "hook output bound"
                assert marker in output, (hook, proc.poll(), bytes(output), stderr_path.read_text())
            os.killpg(proc.pid, signal.SIGKILL)
            assert proc.wait(timeout=10) == -signal.SIGKILL
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=10)
            proc.stdout.close()


report = dict(version=1, status="failed", platform=platform.platform(),
              binary_sha256=digest(a.binary), tests_sha256=digest(a.tests),
              legacy_sha256=digest(a.legacy_binary), production_qualified=False,
              submitted_transactions=0, venue_order_requests=0, measurements=[], cases=[])
try:
    for name, test, ignored, marker in [
        ("capacity", "scheduler_caps_one_read_and_eventually_covers_the_next_order", False, "SCAN_MEASURE "),
        ("http", "full_worker_batch_uses_admission_deadline", True, "HTTP_SCAN_MEASURE "),
    ]:
        args = [str(a.tests), "--exact", "engine::maintenance::tests::batches::" + test,
                "--nocapture", "--test-threads=1", *(["--ignored"] if ignored else [])]
        start = time.monotonic()
        result = subprocess.run(args, env=env, capture_output=True, text=True, timeout=90)
        elapsed = time.monotonic() - start
        log = a.output.with_name(a.output.stem + "-" + name + ".log")
        log.write_text(result.stdout + result.stderr)
        rows = [json.loads(line.partition(marker)[2]) for line in result.stdout.splitlines()
                if marker in line]
        report["measurements"].append(dict(name=name, seconds=elapsed, returncode=result.returncode,
                                           phases=rows, log=log.name, log_sha256=digest(log)))
        assert result.returncode == 0 and len(rows) == 1, (name, result.stdout, result.stderr)
        print(name + ": " + json.dumps(rows[0]), flush=True)
    with tempfile.TemporaryDirectory(prefix="pm-discovery-commits-") as directory:
        root = Path(directory).resolve()
        seed = root / "seed"
        run(a.tests, "--exact", fixture, "--ignored", "--nocapture", "--test-threads=1",
            extra=dict(PM_DISCOVERY_BATCH_DIR=str(seed), PM_DISCOVERY_BATCH_MODE="seed"))
        initial, initial_text = snapshot(seed)
        assert all(o["discovered_trades"] == 0 for o in initial["orders"])
        assert run(a.legacy_binary, "info", seed) == initial_text
        for name, hook, expected_prefix in [
            ("normal", None, 33),
            ("before", "before-discovery-batch-commit", 0),
            ("synced", "after-discovery-commit", 32),
            ("applied", "after-discovery-page-commit", 32),
        ]:
            path = root / name
            shutil.copytree(seed, path)
            apply(path, hook)
            state, text = snapshot(path)
            assert sum(o["discovered_trades"] for o in state["orders"]) == expected_prefix
            journal = path / "seg-00000000000000000001.pmj"
            before = digest(journal)
            assert run(a.legacy_binary, "info", path) == text and digest(journal) == before
            apply(path)
            state, final = snapshot(path)
            assert all(o["discovered_trades"] == 1 for o in state["orders"])
            apply(path)
            assert snapshot(path)[1] == final
            before = digest(journal)
            assert run(a.legacy_binary, "info", path) == final
            assert run(a.binary, "auto-resimulate", path) == final
            assert digest(journal) == before
            report["cases"].append(dict(case=name, recovered_orders=expected_prefix,
                                         final_orders=33, exact_cash_micros=10_000_000,
                                         held_cash_micros=145_200, legacy_output_equal=True,
                                         repeat_did_not_duplicate=True, replay_journal_unchanged=True,
                                         journal_sha256=before))
            print(name + ": committed prefix, holds and legacy replay passed", flush=True)
    report["status"] = "passed"
finally:
    a.output.write_text(json.dumps(report, indent=2) + "\n")
