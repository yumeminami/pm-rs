# Paired service local time

## Observed failure

On 2026-11-29, the unchanged `d59dcb1` stream release reproduced the intermittent
reference-connection assertion on the seventh cycle run. The preserved journal
contains reference inputs 445, 521 and 594 with zero millisecond queue age but UTC
receipt times 1–2 milliseconds ahead of the owner input time. Subsequent link facts
say `reference-resnapshot`; peers report client EOF. Offline recovery and policy
resimulation of that prefix agree. The older failure had no retained journal, so
its exact cause cannot be established from that historical assertion alone.

The owner extrapolates UTC forever from one initial SystemTime/Instant pair, while
workers sample SystemTime for each receipt. The two time bases can diverge. A
separate same-host observation measured about 76 microseconds of divergence over
60 seconds with receipt sampled before the owner projection. The journal proves
the invalid comparison; it does not establish the OS mechanism for the drift.

## Required behavior and mechanism

Sample current UTC after dequeue, so a valid receipt can precede its input event
without relying on a permanent zero-drift assumption. Keep the strict input guard
`received_ms <= event.at_ms`, the 2-second queue-age bound, source sequence checks,
and snapshot barriers. Never rewrite recorded timestamps or weaken replay checks.

The serial owner gets one local clock wrapper. Each call samples SystemTime and
the elapsed Instant. Reuse `pm-clock`'s existing clock-pair validation: UTC and
monotonic elapsed time must differ by at most its 50 ms pair uncertainty, and an
anchor may be at most 30 seconds old. Refresh the anchor after a successful sample
at age 15 seconds; do not refresh first and thereby hide a bad pair or long stall.
Reject backward UTC or monotonic samples. Errors latch for that process and stop
the service. The existing recovery rule still starts a new paused session with
fresh feed snapshots. An input timestamp retains the existing recovered-journal
floor until actual UTC catches up; that floor is not used to qualify clock pairs.

`pm-clock::Sample` is used only to validate a local pair. This is not an exchange
time observation and creates no live send lease or clock authority. The accepted
50 ms uncertainty is explicit, not a sub-millisecond accuracy claim. Larger steps,
backward samples, stale anchors and arithmetic errors fail closed.

Clock state belongs only to the owner thread. A Cell holds a small Copy timeline
so existing read-only clock callbacks can update it without locks or reentrant
borrows. No worker shares it, no new thread or dependency is added, and the clock
does no filesystem/network I/O. A successful sample updates the timeline before
the event is planned; failed samples cannot publish an event. Control INFO exposes
the local mode, sampling anchor and limits. This runtime diagnostic is not part of
the journal digest or recovered authority.

## Alternatives and verification

Increasing tolerated future timestamps would weaken input validation. Clamping
only to receipt timestamps would hide the mismatch and could regress on the next
clock input. Updating anchors before validation would hide discontinuities. Keeping
the fixed projection and widening it indefinitely would accumulate uncertainty.
Use current UTC with bounded, independently checked monotonic intervals instead.

Tests use the captured millisecond discrepancy, fractional boundaries, sustained
slew across anchor refreshes, backward/large steps, stale anchors, sticky faults
and the recovered timestamp floor. The original future/stale input tests remain.
Replay the old failed prefix unchanged, rerun the real peer failure scenario and
the existing debug/release/heartbeat/crash suites. Repeated success alone is not a
root-cause proof; the deterministic clock counterexample supplies that evidence.

Failure fixtures retain stopped-process journals and diagnostics before temporary
directory cleanup, without copying credential files. No change to market/execution
history limits is included in this clock fix.
