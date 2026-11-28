# Paired owner clock validation

Local macOS arm64 evidence, 2026-11-29, extending `d59dcb1`. This fixes a false
reference-data fence caused by comparing worker receipt UTC with the owner's
permanent projection of an earlier UTC/Instant pair. It changes runtime sampling;
recorded timestamps and offline replay rules remain unchanged.

## Preserved failure

The unchanged prior stream release passed six consecutive normal cycle scenarios,
then failed the reference-connection retention assertion on run seven. Its
[baseline report](baseline.json) records the executable hash and journal hashes.
The failing prefix has 646 inputs and these three invalid comparisons:

| Input | Owner time, milliseconds | Receipt time, nanoseconds | Queue age, milliseconds | Later reference resnapshot input |
|---:|---:|---:|---:|---:|
| 445 | 1795887782287 | 1795887782288114000 | 0 | 450 |
| 521 | 1795887785426 | 1795887785428234000 | 0 | 525 |
| 594 | 1795887788376 | 1795887788377783000 | 0 | 598 |

Each receipt appears 1–2 milliseconds in the future after integer conversion.
The owner fences these inputs and requests `reference-resnapshot`; the peer sees
client EOF. These are real engine/worker/peer processes with synthetic feeds.
The original failed segment SHA-256 is
`200053f13f801d7017bc8cb27032393dfe8c91eceee5f9d3958bd4ba085b8e01`.
The stopped-process journal and stdout/stderr remain in local failure evidence;
this report retains a compact extraction, not the full binary journal.

A separate 60-second same-host probe sampled receipt UTC before owner projection
and observed up to 76,125 ns of divergence, including 18 samples crossing an
integer-millisecond boundary. This demonstrates that the two time bases can
diverge; it does not establish the OS mechanism behind the failed run. The older
historical retention assertion had no preserved journal, so its exact cause
remains unknown. The new failure is independently evidenced.

## Change and checks

The [clock design](../../PAIRED_CLOCK_DESIGN.md) specifies current UTC sampling
after dequeue, checked against bounded monotonic intervals. Anchors refresh only
after successful validation. Backward samples, discrepancies beyond 50 ms, stale
anchors and arithmetic failures stop the service. A recovered journal supplies
a timestamp floor, not clock qualification. INFO exposes these runtime bounds
and explicitly reports `exchange_qualified: false`.

Four deterministic clock tests cover the old fixed-projection counterexample,
one hour of synthetic 500 ppm slew across anchor refreshes, backward/large steps,
stale anchors, latched failure and the journal floor. The counterexample uses a
constructed anchor/elapsed pair consistent with the recorded millisecond mismatch;
the actual old anchor was not journaled. No future-receipt tolerance was added.

The complete stream gate passed: all-feature Clippy, workspace tests, release
reference/engine tests, independent debug/release HTTP/WebSocket/control peers,
heartbeat, sequence/provider faults, and SIGKILL after committed fill and payout.
There were 598 Rust pass events and two existing ignored opt-in tests; these are
pass events across build configurations, not 598 unique tests.
[Process reports](stream.json) include INFO clock assertions and the unchanged
reference-connection retention assertion.

Ten additional sequential normal cycle runs all passed with the same fixed
release executable, stopping on any failure rather than retrying. Their
[individual reports](repeated-cycle.json) retain elapsed times, binary/state
hashes and checked monetary outcomes. These are ten independent process scenarios,
not one continuously running account or a multi-day soak. Repeated success is
supporting evidence; the captured comparisons and deterministic counterexample
establish why the old sampling mechanism was wrong.

The new offline `paired-paper` release reopens and resimulates the preserved failed
prefix to the same digest as the old release:
`75342286038615889c22b78dbd84eadef4e7b11bac5412e92021b3cbf670a1dc`.
The [replay report](failure-replay.json) records the matching digests. The complete
journal file inventory and bytes remain unchanged. The six paired scenario reports also
match the previous milestone. The offline release executable itself is byte
identical to the prior release; the clock module is only in `paired-stream`.

The default workspace/production-constraint gate also passed, with 504 Rust pass
events and the same two ignored opt-in tests. The restored default executable is
byte identical to the previous milestone. No dependency manifest changed.
[Validation metadata](validation.json) records source, executable, log and report
hashes, the 720.328 seconds spent in the ten process trials, and omitted checks.

## Reproduction and limits

Run `bash scripts/ci_paired_stream.sh`, `bash scripts/ci.sh`, and the release
`scripts/smoke_paired.py` scenarios. The stream gate can retain reports with
`PM_PAIRED_STREAM_EVIDENCE_DIR` and `PM_PAIRED_CYCLE_EVIDENCE_DIR`. Repeated normal
cycle trials use `scripts/smoke_paired_cycle.py --binary /path/to/pm-engine
--offline-binary /path/to/offline-engine --output /path/to/report.json`; keep
`pm-ctl` alongside the streaming executable. Stop on the first failure. To repeat
the prior-binary scenario, use its `d59dcb1` cycle fixture; the new fixture also
requires the new INFO clock contract. Failure preservation was the only fixture
change during the captured baseline trial; its input flow/assertions were intact.

The fixed clock does not establish exchange time, real feed entitlement,
profitability, live authority or multi-day uptime. Linux, real execution
calibration, the two opt-in long tests and the optional wall-clock rollover
extension were not run here. Existing market/execution/account capacities and
full-history recovery remain unchanged. This fix does not implement archival or
resolve the optional stream dependency-budget exception.
