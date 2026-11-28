# Paired streaming validation

Local integration based on `8de0a62`; these results describe the bounded paper
path, not production deployment or authenticated access to the real service.
See [runbook](../../PAIRED_STREAM_RUNBOOK.md) and
[design](../../PAIRED_STREAM_DESIGN.md). Exact build/source/check identities are in
[validation.json](validation.json).

The new gate passed 547 Rust test-result events: 454 in the combined workspace
configuration, 24 release feed tests and 69 release engine library tests. Counts
include repeated tests across configurations; they are not unique test counts.
The two existing opt-in long tests remain ignored. New cases cover exact decimal
normalization, channel/series sequencing, provider acknowledgement binding, empty
snapshots, malformed/future inputs, bounded queues, retry intervals, stale reset
requests, complete-frame matching, paired gap isolation, tick changes, sessions,
offline recovery/resimulation and maximum-size control views.

The default, public-market, legacy-paper, pinned-strategy and normalized paired
gates also passed. All six prior paired scenario summaries and both durable crash
prefixes exactly match the earlier evidence across debug, release and fault
profiles, excluding their rebuilt binary hashes. The default release binary was
restored after testing optional features. Default dependencies remain 16 direct /
100 total; the optional stream graph is 18 / 115 with no newly added packages.

[Debug](debug.json) and [release](release.json) process scenarios use an independent
Python WebSocket peer, a real engine and `pm-ctl`. Synthetic credentials go only
to numeric loopback. Both scenarios verify:

- Authentication acknowledgement precedes subscription; accepted exact decimal
  strings, rather than the approximate numeric field, drive model input.
- Two outcome books drive one shared account. One 10-share maker fill at 0.4
  leaves 6,000,000 exposure cash micros; settled cash remains 10,000,000 because
  the fill is provisional. No real order is sent.
- A single outcome reconnect retains the other subscription; reference sequence
  gaps reconnect; provider fallback parks the reference worker without retries.
- Reopening the service starts session 2 paused; session-1 controls fail. Full
  offline recovery and policy resimulation agree, using a binary built with
  `paired-paper` and no network features.
- Public credential-file permissions and symlinks fail before network access.
  Secret canaries and credential paths are absent from the journal, INFO output
  and engine diagnostics. Server ping/pong works; release also checks application
  ping/pong.

[Crash](crash.json) kills the engine with SIGKILL after the fill record is durable
and before in-memory publication. Offline recovery and a new paused session show
exactly one execution and the same cash amount. In that crash-only report,
`provider_failure_parked`, `sequence_gap_reconnected` and `opposite_book_retained`
are false because those scenarios belong to the separate debug/release profiles;
they do not describe failed assertions. Real-time runs intentionally do not compare
whole-state hashes across profiles, since their source timestamps differ.

The queue test leaves the authenticated reader undrained, proves a 64-fact bound
and offline status before a replacement connection can authenticate. The control
view test constructs maximum history/control-ID payloads that exceed the socket
budget in the full offline view, then verifies the compact reply remains below
64 KiB. The owner clock retains fractional milliseconds until the final rounding;
separately rounding its base and elapsed interval could misclassify its own input
receipt as a future timestamp. Peer-generated fixture trade timestamps share the
snapshot thread to avoid manufacturing source-time regressions.

No real keys, real reference-feed access, exchange orders or wallet transactions
were used. Linux execution, long soaks, latency/resource SLOs, current effective
parameters, actual-fill calibration, market rollover, paired resolution/redemption
and realized PnL remain unverified or unfinished. The optional WebSocket dependency
budget exception remains unresolved. Local build-cache exhaustion occurred during
an earlier attempt; regenerable incremental artifacts were cleared and the final
gate was rerun successfully. This branch has not been pushed.
