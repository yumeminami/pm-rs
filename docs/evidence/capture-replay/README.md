# Capture-to-shared-account replay acceptance

Base `9a665389e5b6abaa4d558dffe98a72f4dd8aeec7`. The adapter now projects a verified
continuous capture into the existing paired stream inputs, preserving original
availability, raw book frames, reference facts, source generations and fences.
`paired-apply-lines` keeps one durable owner open while reading bounded JSONL.
See the [design](../../CAPTURE_REPLAY_DESIGN.md) and [runbook](../../CAPTURE_REPLAY.md).

## Ready-input comparison

An independent loopback HTTP/WebSocket peer produced an eight-second tape with
93 capture entries. It includes a deliberate invalid book frame, one book
reconnect and a reference sequence gap/reconnect. The adapter uses fixed parameters,
synthetic opening cash and the documented synthetic idle scheduler. No real
reference credentials, wallet labels, settlement labels or parameter fitting were
used. The [frozen tape](../../../fixtures/capture-replay/README.md) can be rerun
offline, including strict recorder verification.

| Observation on the same tape | Debug | Release |
| --- | ---: | ---: |
| Committed owner events | 130 | 130 |
| Ready model cases compared with pinned Python | 93 | 93 |
| Conditional policy comparisons | 508 | 508 |
| Policy cases with available fair value | 372 | 372 |
| Policy cases with reservations / inventory | 369 / 404 | 369 / 404 |
| Maximum probability / fair-value error, in 10^-12 units | 4 / 1 | 4 / 1 |
| Comparison failures | 0 | 0 |

The final state hash is identical in both profiles:
`d40eb91c9dab2d96f94161c6d7b3b76480f1b0a583f6101a9b1f5746b5b20e3b`.
The account ends paused with no cash reservation; it retains a synthetic provisional
fill of three Up shares for 1.2 collateral units. The fill remains unsettled and
uncalibrated. Thirty-four model observations hold on book coverage and three hold
on pause. A `Quoted` policy result is not a count of newly created orders.

These are conditional comparisons on actual Rust pre-decision states. They do not
compare an independently evolving Python account, prove full Python runtime parity,
validate real reference access or reproduce FVM's private policy. The initial live
loopback run and final frozen-source replays are recorded separately; timing values
include subprocess/file work and are not controlled performance benchmarks.

## Real-input rejection

The earlier 231,330-entry public capture was verified and passed to the same
adapter. It was rejected because it is books-only and has no Chainlink reference
series/channels. `quality.json`/`result.json` were written, no strategy journal was
created, and the original archive hashes stayed unchanged. This is evidence of
correct admission failure, not a real-data pricing result.

## Verification and limits

Both full engine profiles passed **329 tests, zero failed, 11 ignored each**.
The new Rust cases check line/framing/schema/order bounds, reject malformed input
before opening a journal, and compare 4,100 streamed events with direct owner
application, full-file exact retry beyond the resident input cache and resimulation.
Three Python tests exercise chronology, millisecond/age rounding, original raw
frames, old reference deliveries after a new status, gaps, receipt causality,
clock discontinuities and missing reference channels.

The loopback harness replays one capture in both profiles, verifies ready Python
comparisons, unchanged source files, absent secret canaries, exact retries and
malformed-file rejection without journal changes. Final scripts were rerun on the
frozen tape in both profiles and on the real books-only rejection case.
The retained pre-recorder paired-paper binary also exactly resimulates the new
130-event journal to the same state hash without changing any journal files.
See [old-reader compatibility](old-reader-resimulation.json); no paired log schema
change was required for streaming ingestion.

Workspace all-feature/default clippy, production forbidden-lint checks, layer and
dependency bounds, design comments, venue terminology, tracked-target and format
checks passed. `ci_capture_replay.sh` records the runnable sequence and is wired
into CI, but the whole new wrapper and top-level `ci.sh` were not invoked as units;
the commands above were executed explicitly. No Linux execution or remote CI is
claimed. The [validation record](validation.json) retains command-development
failures and log-copy normalization; raw logs remain in the named local directory.

The bounded adapter preserves current account, input and audit limits. It does not
establish sustained multi-day replay or operational readiness. Qualified real
reference capture, independent execution calibration, Linux operations and fresh
forward FVM evaluation remain open. All result qualification flags stay false.
