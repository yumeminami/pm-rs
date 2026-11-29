# Automatic redemption request/result acceptance

Source base `e839bf8c76c79be5e69c86ea1b2cfb7815dac968`, 2026-11-29.
The running authenticated cycle owner now records stable external-tool requests,
accepts transaction results through local control, verifies receipts on its read
worker and credits the same account. Transaction submission stays in the external
operator-approved tool, as required by rebuild plan section 2.6. Production
placement remains held; all transactions and venue requests below are synthetic.
The [validation record](validation.json) binds checks and artifact hashes to the
final [source patch and binaries](source-builds.json).

## Durable boundaries and ordinary checks

[Debug](crash-debug.json) and [Release](crash-release.json) each kill real owner
processes before and after request, result and money commits. Every recovered
prefix matches the independent uninterrupted reference, retries append nothing,
and offline resimulation is exact without credentials or RPC. The pre-request
reader accepts the old prefix and rejects the new lifecycle. No process fixture
is being represented as continuous-service evidence.

The final [Debug](debug-tests.log) and [Release](release-tests.log) engine/control
matrices each pass 290 tests, with six intentionally ignored engine fixtures or
isolated capacity measurements. The new ignored process fixture is exercised by
the six crash cases above. Other ignored capacity/HTTP fixtures were not repeated
for this feature. The unchanged default configuration passes 99 tests, with two
ignored fixtures, in [default-tests.log](default-tests.log). Counts overlap across
configurations. [Full-feature](clippy-all.log) and [default](clippy-default.log)
Clippy checks cover the changed engine/control packages with warnings denied.

Tests require fresh whole positions, new-session balance reads, a resolved ended
market, terminal orders and no financial work pending. They reject a changed
reported transaction, a prior conversion of another leg, altered position amounts,
stale worker results and forged work. An unavailable RPC never supplies cash.
A 128-unresolved-market scheduling test keeps each active discovery rotation at
at most five jobs: four current/next queries and one rotating resolution. This
bounds backlog interference, not network or filesystem latency.

## Complete running-service acceptance

The final [Debug](service-debug.json) and [Release](service-release.json) runs both
complete the actual engine/control/WebSocket/CLOB/RPC protocol harness through a
real five-minute window boundary. These are fresh complete runs after the fixture
corrections below. Both produce ten signed placements, each independently checked
by the pinned `polymarket-client==0.20.1` SDK; the CLOB peer also verifies HMAC.

After eight placements, finalized synthetic fills leave 9,196,000 cash micros,
4,000 fee micros and 1,000,000 shares in each old outcome. Public resolution
creates a stable request but credits nothing. Local control rejects a stale
session and a changed transaction, and accepts an exact result retry. Unavailable
receipt providers leave money unchanged and the result pending. A real SIGKILL
and restart preserve that result without re-export or order resend.

Two bound providers then supply the matching finalized conversion, which credits
exactly 1,000,000 micros once and clears the old positions. After balance and
authorization refresh, the same account places two orders in the next market
window. The final cash is 10,196,000 micros with zero inventory; this synthetic
balance is not a profitability result. Cancellation holds persist until order
evidence permits release. Shutdown completes normally, all credential files are
removed, and offline policy resimulation exactly matches INFO without changing
the journal. The prior reader rejects the new lifecycle records.

The third service startup takes 42.759 s in Debug and 2.732 s in Release, within
the existing 60-second full-recovery bound. These are protocol-harness observations,
not isolated performance comparisons. The stopped accounts contain 37,840,727
and 39,799,442 journal bytes respectively; their paths and hashes are recorded in
[validation.json](validation.json), while the large journals remain outside git.
Both reports retain `production_placement_qualified: false`.

## Existing journal recovery

The unchanged 32,011,192-byte execution-service journal retains SHA-256
`fc75c1b5af20b7f5db8d4884a43b95baee2cb3a97953de234f9a8d5576ae9b5a`.
Both commands reproduce the complete prior reference output, SHA-256
`ac401adbfd4fa9274167f7f7206687779089b685ae92a6045b9876c709eb7709`.

| Production build (`auto-strategy`) | INFO | Policy resimulation |
| --- | ---: | ---: |
| [Debug](recovery-debug/results.json) | 57.249 s | 57.323 s |
| [Release](recovery-release/results.json) | 6.187 s | 6.075 s |

The 60-second deadline is unchanged. Measurements use warm filesystem caches on
Apple M4 / macOS 27.2 / Rust 1.93.0, without concurrent builds, profilers or running
services. The service-test drivers were waiting for the next real window.
This is compatibility evidence, not a claimed speedup. Debug margin remains small.

## Retained failures and corrections

- The initial owner fixture inserted a manual signed order into a strategy account;
  the existing unplanned-Prepared guard rejected it. It now signs actual policy
  proposals. [Log](initial-manual-plan-failure.log).
- Synthetic fills initially exceeded the maker fee cushion, and later balance
  samples reused a block height with different timestamps. Account guards correctly
  held the requests; the fixtures now use bounded fees and distinct canonical cuts.
  [Fee](fee-fixture-failure.log), [balance](balance-fixture-failure.log),
  [block](same-block-fixture-failure.log).
- A test assertion required `Debug` on a worker job, and Clippy caught three test
  issues. Those were fixed without adding a production trait or relaxing lints.
  [Build](worker-assert-build-failure.log), [Clippy](clippy-initial-failure.log).
- The first crash harness treated INFO's qualification alarm as a financial alarm;
  the historical fixture intentionally lacks fresh send authority. It now asserts
  exact money and financial work, while unit tests check the internal alarm.
  [Log](crash-summary-fixture-failure.log).
- Persistent work can exist during a new pending scan. The first service test
  queried export immediately; it now waits for the actual export readiness gate.
  [Log](service-export-race-failure.log).
- A post-window restart used the small-seed 10-second readiness wait. A 29.6 MB
  journal did not fit it. Whole-cycle startup now uses the same existing 60-second
  recovery deadline as INFO/resimulation; this failure is not counted as a pass.
  [Log](service-short-startup-failure.log), [state](service-debug-failure.json).
- The first post-window reference bootstrap still named the previous window's
  opening TWAP. Cash had already reached 10,196,000 micros, but the strategy
  correctly held new quotes with `Reference`/`InvalidFv`. The synthetic peer now
  supplies the current window's opening observation on the new source session.
  [Log](service-old-reference-failure.log), [state](service-release-failure.json).
- The next service attempts completed conversion, next-window orders and shutdown,
  then a harness request-ID variable shadowed its credential-file path during
  cleanup. Renaming that variable fixes the reporter; those attempts remain failures.
  [Debug](service-debug-cleanup-failure.log), [Release](service-release-cleanup-failure.log).

## Scope and reproduction

Use [the request/result runbook](../../AUTOMATION_REDEMPTION.md) and
`scripts/ci_redemption_work.sh`, supplying a frozen `e839bf8` reader and the pinned
offline SDK environment. The separate Linux CI job is configured but has not been
executed here. Local execution is macOS only.

CTF/AutoRedeemer/direct-module/partial-amount routes, correcting a reported hash
with definitive failure evidence, market/instrument retirement, 72-hour operation,
live calibration and production qualification remain open. Registries are still
bounded at 128 markets / 256 instruments. This closes one request/result lifecycle,
not the full trading-system goal. The change exceeds 400 net lines because the
durable request/result records, owner integration, control protocol, process crash
matrix and actual protocol fixtures must be reviewed together.
