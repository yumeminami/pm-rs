#!/usr/bin/env python3
"""Alternate immutable old/new execution owners on real loopback journals.

Every successful prefix is read by both executables without journal mutation.
Expected money is explicit, including faults and deficits, rather than copied
from either implementation. No credentials or public network are used.
"""
import argparse
import hashlib
import json
import os
import selectors
import subprocess
import tempfile
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--binary", required=True, type=Path)
parser.add_argument("--legacy-binary", required=True, type=Path)
parser.add_argument("--venue", required=True, type=Path)
parser.add_argument("--output", type=Path)
args = parser.parse_args()
engine, legacy, venue = (p.resolve() for p in (args.binary, args.legacy_binary, args.venue))
env = dict(os.environ)
for name in ("CREDENTIALS_DIRECTORY", "PM_ENGINE_PAUSE_AT"):
    env.pop(name, None)
results = []


def digest(value):
    return hashlib.sha256(value).hexdigest()


class Scenario:
    def __init__(self, directory, name, first, cash=10_000_000, fill=True):
        self.work, self.name = directory / name, name
        self.work.mkdir()
        self.account = self.work / "account"
        self.writer = first
        self.prefixes = []
        self.blocked_sell_attempts = 0
        command = [str(venue), "--bind", "127.0.0.1:0", "--state", str(self.work / "venue"),
                   "--log", str(self.work / "requests"), "--init"]
        if fill:
            command.append("--fill-during-cancel")
        self.peer = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(self.peer.stdout, selectors.EVENT_READ)
                assert ready.select(10), "mock venue startup deadline"
            self.endpoint = self.peer.stdout.readline().strip()
            assert self.endpoint.startswith("127.0.0.1:"), self.endpoint
            self.step("init", str(cash), "1234")
        except BaseException:
            self.close()
            raise

    def close(self):
        self.peer.kill()
        self.peer.communicate(timeout=5)

    def run(self, binary, action, *arguments, reject=None):
        command = [str(binary), action, str(self.account)]
        if action in ("place", "cancel", "recover"):
            command.append(self.endpoint)
        process = subprocess.run(command + list(map(str, arguments)), env=env,
                                 capture_output=True, text=True, timeout=15)
        if reject:
            assert process.returncode != 0 and reject in process.stderr, (action, process.stderr)
            return
        assert process.returncode == 0, (self.name, action, process.stderr)
        return json.loads(process.stdout)

    def journal(self):
        return [(p.name, digest(p.read_bytes())) for p in sorted(self.account.glob("*.pmj"))]

    def verify(self, expected):
        before = self.journal()
        assert before, "missing journal segments"
        assert self.run(legacy, "info") == expected, (self.name, "old reader drift")
        assert self.run(engine, "info") == expected, (self.name, "new reader drift")
        assert self.journal() == before, (self.name, "readers mutated journal")

    def step(self, action, *arguments):
        value = self.run(self.writer, action, *arguments)
        self.verify(value)
        self.prefixes.append(dict(action=action, writer="old" if self.writer == legacy else "new",
                                  summary_sha256=digest(json.dumps(value, sort_keys=True).encode())))
        return value

    def place(self, order=1, side="BUY", size="5", cash_fee=100_000, share_fee=100_000):
        path = self.work / "input.json"
        path.write_text(json.dumps(dict(id=order, token="1234", side=side, price="0.44", size=size,
            order_type="GTD", expiration=2_000_000_000, salt=order, timestamp_ms=1_700_000_000_000,
            cash_fee_cap=cash_fee, share_fee_cap=share_fee)))
        return self.step("place", path)

    def execution(self, order=1, **changes):
        state = self.run(self.writer, "info")
        row = next(r for r in state["orders"] if r["id"] == order)
        value = dict(id=order, order_hash=row["hash"], trade_id=f"fill-{order}", token="1234",
                     side="BUY", collateral_micros=2_000_000, quantity_micros=5_000_000,
                     cash_fee_micros=30_000, share_fee_micros=100_000,
                     status="final", source="direct", evidence_id="compatibility-fixture")
        value.update(changes)
        path = self.work / "execution.json"
        path.write_text(json.dumps(value))
        return self.step("execution", path)

    def finish(self, value, fault=None):
        if value["alarm"]:
            # This SELL has enough final inventory. The alarm must block even
            # risk that could otherwise pass its per-asset funds check.
            intent = json.loads((self.work / "input.json").read_text())
            intent.update(id=2, salt=2, side="SELL", size="1", cash_fee_cap=0, share_fee_cap=0)
            blocked = self.work / "blocked-sell.json"
            blocked.write_text(json.dumps(intent))
            journal, requests = self.journal(), (self.work / "requests").read_bytes()
            for binary in (legacy, engine):
                self.run(binary, "place", blocked, reject="placements held")
                self.blocked_sell_attempts += 1
            self.verify(value)
            assert self.journal() == journal
            assert (self.work / "requests").read_bytes() == requests
        if fault:
            durable = b"".join(p.read_bytes() for p in self.account.glob("*.pmj"))
            assert fault.encode() in durable, (self.name, "legacy fault spelling changed")
        results.append(dict(case=self.name, prefixes=self.prefixes, final=value,
                            journal_segments=self.journal(), fault=fault,
                            blocked_sell_attempts=self.blocked_sell_attempts))


def money(value, cash, shares, cash_fees, share_fees):
    expected = dict(cash_micros=cash, inventory_micros=shares,
                    cash_fees_micros=cash_fees, share_fees_micros=share_fees)
    assert {k: value[k] for k in expected} == expected, value


with tempfile.TemporaryDirectory(prefix="pm-execution-compat-") as directory:
    for direction, first, second in [("old_new", legacy, engine), ("new_old", engine, legacy)]:
        for name in ("buy_sell", "reversal", "first_reversed", "conflicting_terms", "conflicting_finality", "late_overfill"):
            overfill = name == "late_overfill"
            s = Scenario(Path(directory), direction + "_" + name, first,
                         cash=2_200_000 if overfill else 10_000_000, fill=not overfill)
            try:
                s.place(cash_fee=0 if overfill else 100_000, share_fee=0 if overfill else 100_000)
                s.step("cancel", "1")
                if name == "buy_sell":
                    pending = s.execution(source="stream")
                    money(pending, 7_970_000, 4_900_000, 30_000, 100_000)
                    assert pending["available_shares_micros"] == 0
                    s.writer = second
                    final = s.execution()
                    assert final["available_shares_micros"] == 4_900_000
                    assert s.execution() == final
                    assert s.execution(status="reversed", source="stream") == final
                    s.place(2, "SELL", "4.9", cash_fee=20_000, share_fee=0)
                    s.step("cancel", "2")
                    final = s.execution(2, side="SELL", collateral_micros=2_200_000,
                                        quantity_micros=4_900_000, cash_fee_micros=20_000, share_fee_micros=0)
                    money(final, 10_150_000, 0, 50_000, 100_000)
                    assert not final["alarm"]
                    s.writer = first
                    assert s.step("recover") == final
                elif name in ("reversal", "first_reversed"):
                    if name == "reversal":
                        pending = s.execution(status="provisional")
                        money(pending, 7_970_000, 4_900_000, 30_000, 100_000)
                        assert s.execution(status="reversed", source="stream") == pending
                    s.writer = second
                    final = s.execution(status="reversed")
                    money(final, 10_000_000, 0, 0, 0)
                    assert final["financial_pending"]
                    assert s.execution(status="reversed") == final
                    assert s.execution(source="stream") == final
                    s.writer = first
                    final = s.step("recover")
                    money(final, 10_000_000, 0, 0, 0)
                    assert not final["financial_pending"]
                elif name.startswith("conflicting_"):
                    final = s.execution()
                    s.writer = second
                    if name == "conflicting_terms":
                        final = s.execution(collateral_micros=1_990_000)
                        fault = "Settlement(ChangedExecution)"
                    else:
                        final = s.execution(status="reversed")
                        fault = "Settlement(ConflictingFinality)"
                    money(final, 7_970_000, 4_900_000, 30_000, 100_000)
                    assert final["alarm"]
                    s.finish(final, fault)
                    continue
                else:
                    s.writer = second
                    final = s.execution(collateral_micros=2_640_000, quantity_micros=6_000_000,
                                        cash_fee_micros=100_000, share_fee_micros=0)
                    money(final, -540_000, 6_000_000, 100_000, 0)
                    assert final["alarm"] and final["available_cash_micros"] == -540_000
                    assert final["orders"][0]["state"] == "Canceled"
                s.finish(final)
            finally:
                s.close()

report = dict(binary_sha256=digest(engine.read_bytes()), legacy_binary_sha256=digest(legacy.read_bytes()),
              venue_sha256=digest(venue.read_bytes()), cases=results, both_readers_equal=True,
              journal_unchanged_by_readers=True, live_orders=0)
rendered = json.dumps(report, indent=2) + "\n"
if args.output:
    args.output.write_text(rendered)
else:
    print(rendered, end="")
