# Local Debug and Release execution-history acceptance passed

Both complete service scenarios pass the unchanged 60-second readiness and
offline-recovery deadlines. See [validation.json](validation.json),
[Debug](service-debug.json), [Release](service-release.json) and the
[complete CI log](ci.log). Production placement remains held; Linux has not run.

| Observation | Debug | Release |
| --- | ---: | ---: |
| Verified receipts seeded by the real owner | 4,000 | 4,000 |
| Additional receipts settled by continuous service | 128 | 128 |
| Retired / final resident executions | 2,112 / 2,016 | 2,112 / 2,016 |
| Maximum resident executions observed by control queries | 2,047 | 2,047 |
| Initial readiness | 52.433 s | 5.507 s |
| SIGKILL restart readiness | 54.687 s | 6.142 s |

Both runs interrupt pending receipt work, restart paused without resending,
finish settlement, and retry an archived receipt without booking again. Changed
finalized anchors are refused before commit. Exact cash is 9,830,752 micro-units,
cash fees 4,128, and inventory 206,400 for each asset. Offline info and policy
resimulation agree completely, and the journal hashes remain unchanged.

The frozen `6112930` reader accepts the prefix immediately before the first new
retirement record, then rejects the prefix containing that record. The strategy
is paused and its feeds deliberately unavailable throughout this test; no POST
or DELETE is sent. This is receipt maintenance and recovery qualification with
synthetic loopback peers, not active-strategy, live-venue or sustained-operation
qualification. Only the last 128 receipts traverse the HTTP/RPC service peers.

## Fixed-corpus comparison

Resolving one page's repeated order hash once removes repeated index reads and
full order restoration. Every allocation still checks owner, wallet, instrument
and side. The bounded projection exists only while the serial owner's account
and index are unchanged. [Contract](../../AUTHENTICATED_HISTORY_VALUES.md).

On the same stopped 32,011,192-byte service journal, both profiles preserve the
complete pre-optimization reference output (`ac401adb…`) and journal bytes:

| Profile | Info | Resimulation |
| --- | ---: | ---: |
| Debug | 57.782 s | 57.484 s |
| Release | 6.573 s | 6.042 s |

The [Debug result](debug/results.json) and [Release result](release/results.json)
include binary/source-journal hashes; adjacent `.time` files contain OS resource
counters. These are single warm-filesystem runs without concurrent builds or
profilers. Debug has little margin below the deadline; these observations are
not latency percentiles or a guarantee on other hardware.

The original execution feature's [Debug failure](../authenticated-execution-retention/README.md)
and the value-cache change's [remaining service failure](../recovery-history-values/README.md)
remain preserved. No format, financial rule, capacity constant or deadline was
changed to make these tests pass.

## Reproduction and remaining limits

`scripts/ci_execution_history.sh` runs 33 ledger tests and 141 engine tests per
profile, freezes both binaries before timing, then runs both full service cases.
The focused history/store suite also passes 31 tests in each profile; these
groups overlap. The ordinary engine matrix skips its two expensive cases; the
service workflow explicitly runs the seeded-account case. The separate owner
capacity case remains opt-in. Clippy and final production/layer/format checks
are recorded in validation.json. The earlier full workspace matrix is retained
with the initial execution feature.

Build an `auto-strategy` reader from `6112930b35d97a3f1ceea3d66b5eabddc56d54ab`
in a separate target directory, then run:

```sh
PM_EXECUTION_LEGACY_ENGINE=/path/to/frozen-6112930/pm-engine \
PM_EXECUTION_EVIDENCE_DIR=/tmp/execution-evidence \
  bash scripts/ci_execution_history.sh
```

A separate Linux CI job now runs this recipe; it has not executed remotely in
this session. Per-order discovery limits, instrument/market bounds, lifetime
replay cost, settlement and capital reuse, 72-hour operation and live venue
qualification remain open. This result does not establish unlimited history.
