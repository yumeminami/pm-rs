# Independent continuous recorder acceptance

Base: `dc842bb6b63c5c4029ea91aba9619caf18c0f644`. Implemented a separate bounded
`pm-recorder` using the existing public/reference transports and segmented journal.
It has no account or order authority. See the [design](../../RECORDER_DESIGN.md)
and [runbook](../../RECORDER_RUNBOOK.md).

## Actual public observations

Both manual runs used public BTC/ETH books through the existing local proxy on
macOS 27.2, Apple M4 (10 CPU cores, 16 GiB). No reference credentials or orders
were used. Each observed four market identities over two adjacent five-minute
windows, including prefetch and retirement, with only partial coverage of the
first/last windows. These are acquisition checks, not strategy evaluations.

| Observation | Initial run | Repeat after bounded publication wait |
| --- | ---: | ---: |
| Recorded monotonic duration | 330.044 s | 245.025 s |
| Entries / raw market frames | 312,308 / 312,195 | 231,330 / 231,308 |
| Markets / books / segments | 4 / 8 / 5 | 4 / 8 / 4 |
| Observed transport gaps | 46 | 0 |
| Shutdown discards | 0 | 0 |
| Maximum receipt-to-owner delay | See later diagnosed report | 98,168,542 ns |
| Maximum 5-second-sampled RSS | 8,144 KiB | 8,416 KiB |
| Strategy / fill qualified | No / No | No / No |

The first run exposed immediate queue-full disconnects. Recorder readers now keep
the same 64-slot bound but allow up to 500 ms for publication, cancellable on
stop/reset. Default trading readers still fail immediately. Receipt timestamps
precede waiting. Independent loopback burst tests require all 200 immediate
frames to arrive; the two real periods are **not** a controlled market A/B test.
Sampled RSS is not true peak memory. Zero observed gaps does not establish that
the provider delivered every event.

The repeat still has **13,479 invalid-book frame observations**. Static diagnostics
include 73 timestamp regressions, 178 crossed-depth errors, 780 best-price
disagreements and 12,401 snapshot-required errors. Invalid observations can also
include ignored/trade messages while a book remains invalid. The first run's
[source-time counterexample](source-time-regression.json) contains a 2 ms backward
source timestamp within one connection generation. Existing fold checks remain
intact. Missing Chainlink spot/TWAP and invalid/stale books must hold trading.

The repeat's Debug and Release verification reports are identical; file hashes
before/after verification are unchanged. Source file hashes match the invocation
snapshot. The repeat helper froze its exact binary beside the archive. Public
reports/configuration/provenance and file hashes are included here; large raw
archives and binaries remain outside Git at the paths in
[public-comparison.json](public-comparison.json).

## Measured export correction

Exporting the first archive without buffering timed out at 90 seconds after
122,883,409 bytes. A 64 KiB output buffer completed the same 315,189,467-byte JSONL
export in 8.888 seconds. The entire old partial prefix is byte-identical and old
report fields agree. These are single host measurements, not a throughput SLA.
See [before](export-before.json) and [after](export-after.json).

## Validation

`scripts/ci_recorder.sh` passed as a whole. Each Debug/Release profile passed 225
tests with one ignored full crash matrix, and the process harness passed. It
checks bounded burst delivery, reconnects, reference sequence gaps, secret
canaries, live lock exclusion, read-only corruption rejection, export identity,
SIGKILL incompleteness and a 16 MiB byte cap with counted queued discards.

Each engine profile passed 326 tests with 11 ignored. Paired service process tests
also passed in both profiles, including parameter changes and old-reader exact
resimulation. Workspace all-feature/default clippy, production forbidden-lint
checks, layers, dependency count, design comments, venue terminology, tracked
target checks and `cargo deny check` passed. Cargo deny retained existing warnings.
The full top-level `ci.sh` and Linux execution were **not** run. Exact commands,
environment and retained initial failures are in [validation.json](validation.json)
and the logs. Earlier `tests-*.log`/`smoke-*.json` are historical; final artifacts
use `final` in their names or `ci-recorder-final.log`.

Default dependency graph: 98 total / 83 external / 16 direct external packages.
Capture-enabled graph: 113 total / 98 external; the existing optional WebSocket
release-budget decision is still unresolved. No dependency-budget waiver or FVM
qualification is implied. Qualified reference access, capture-to-strategy replay,
independent fill calibration, supervised Linux operation and sustained forward
evaluation remain open.
