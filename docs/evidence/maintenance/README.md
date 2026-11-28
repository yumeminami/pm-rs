# Continuous execution accounting evidence

Validated on macOS 27.2 arm64 with Rust 1.93.0, 2026-11-28. Accounts, keys,
receipts and endpoints are public fixtures or synthetic loopback peers. No live
order was submitted. [Design and configuration](../../SERVICE_MAINTENANCE.md).

## Checks

The final source passed `scripts/ci.sh`: 382 workspace tests and 73 process tests,
zero failures. The two existing opt-in tests (`random_differential_full` and
`kill_full_matrix`) remain ignored. All-target/all-feature Clippy and 79 selected
release library tests passed. Production, dependency, audit and layer checks
passed. The graph remains 16 direct external dependencies, 86 external packages
and 100 packages including the workspace. No dependency limit was raised.
[validation.json](validation.json) records executable and log hashes, counts,
environment and the implementation patch hash relative to its base commit.

New process checks cover automatic balance/permission qualification, missing key
and RPC outage recovery, refusal to start an enrolled account without maintenance,
and real SIGKILL after acquisition or durable authorization Begin. Offline replay
does not perform reads or regain authority; a new service starts paused and reads
again. With a deliberately slow background RPC and no foreground order call,
INFO plus PAUSE completes within one second. This is not a general latency claim.

Tests reject an authorization failure with the wrong generation, reject a forged
enrollment flag on replay, and prevent an unavailable challenge from reusing an
old completed authorization.
Evidence delayed in the owner queue cannot qualify fresh funds. New-process scan
coverage starts empty and expires after 30 seconds. A persisted unfinished scan
is resumed for accounting, but completing its tail does not qualify coverage:
the process must then scan from the head. That boundary was caught during review
and has a dedicated persisted-reopen regression in debug and release.

## Independent service flows

Build the default release programs and run the Python standard-library oracle:

```sh
cargo build --release -p pm-engine -p pm-ctl -p pm-mock-exchange --locked
python3 scripts/smoke_maintenance.py --mode eoa
python3 scripts/smoke_maintenance.py --mode owner
python3 scripts/smoke_maintenance.py --mode session
python3 scripts/smoke_maintenance.py --mode owner --cursor-cycle
python3 scripts/smoke_runtime.py
```

The [EOA](release_eoa.json), [wallet owner](release_owner.json) and
[session key](release_session.json) profiles all use the same default release
engine. They place a V3 budget BUY, automatically discover its two transactions,
and book the later receipt while the earlier one is unavailable. Partial truth
is 8.89 collateral, 2.75 shares and an outstanding financial hold. After actual
SIGKILL, the second service starts paused and recovers the other receipt without
the private key. Funds then qualify at 7.77 collateral / 5.5 shares / 0.03 fees.
Restoring the key allows authorization to qualify; explicit resume and SELL
finish at 10.26 collateral / 0.5 shares / 0.04 fees. Each profile makes exactly
two POSTs, and neither restart nor repeated discovery duplicates money or orders.

The independent peers check exact SDK fixture order bytes, authenticated request
HMACs, PositionManager/pUSD targets, finalized block selectors and receipt logs.
Dynamic authorization challenge shape/length is checked here; this is not a new
claim that every dynamic challenge was regenerated with the SDK. Existing SDK
challenge vectors remain covered by the signing tests. Secret/signature canaries
are absent from the journal. Offline replay remains identical after the peers
shut down. Page/RPC counts in the JSON are observations, not timing invariants.

The [cursor-cycle profile](release_cursor_cycle.json) observes the bounded cycle
fault, restores valid pages, and completes the same money flow. The separate
[fault-build profile](fault_execution_commit.json) kills the owner immediately
after execution evidence commit, before the monetary decision; replay completes
the committed evidence once and continues. Reproduce it after building the fault
binary with the process tests:

```sh
cargo build -p pm-ctl -p pm-mock-exchange --locked
cargo test -p pm-engine --features fault-injection --locked --test crash
python3 scripts/smoke_maintenance.py --binary target/debug/pm-engine \
  --mode session --crash-at-execution-commit
```

The [legacy runtime profile](legacy_runtime.json) exercises the default release
without maintenance: three sessions, STOP exit 78, cross-process write fencing,
one POST and one DELETE, final cash 10 and no held funds. Legacy operation and
the production new-order hard gate are preserved.

## Remaining scope

These are functional/recovery checks for a two-order synthetic account. Every
known order is scanned; 512 is an admission bound, not proven capacity to maintain
30-second coverage. Growing history, request limits, archival and sustained-load
behavior need measurement and design work. Foreground order calls remain
synchronous. Linux, cross-uid, disk/power-loss and long-duration tests are absent.
Continuous market feeds/strategy, remote open-order/orphan reconciliation,
heartbeat, independent emergency cancellation and live wallet/venue qualification
remain outstanding. A trade scan is not proof that no remote orphan exists, and
STOP is not proof of cancellation. This does not establish industrial readiness.
