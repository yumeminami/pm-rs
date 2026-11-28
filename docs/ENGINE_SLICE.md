# Executable order lifecycle

The next acceptance unit is a running trader and an independent venue process.
It must prove durable preparation before sending, no POST replay after SIGKILL,
aggregate cash/share limits, and identical balances after replay. Component tests
alone do not establish these properties.

One engine owns the journal lock and changes state serially. Network operations
are bounded; HTTP/1.1 uses hyper directly, with no retry, redirect or connection
pool. This first executable supports only an explicit numeric loopback endpoint
and a public throwaway signing key. Live TLS, credentials, signature type 3,
private feeds, settlement reversals and deployment are separate unfinished work.

Initialization durably records opening cash and the single supported instrument.
An intent, its reservation and Prepared share one commit. Replay creates an order
only upon its Prepared, never from an incomplete prefix. Typed permits authorize
the single POST; recovery cannot reconstruct a permit. A failed journal operation
ends the operation and requires reopen. Every observed response is journaled
before derived state changes. Recovery can finish classification of recorded
responses without contacting the venue.

Engine payloads use an explicit version and JSON within one `engine_json=` field
of the existing UTF-8 key/value record format. Each classified observation is one
atomic fact containing its cumulative booked amounts and resulting order state;
no separate mutable balance file exists. Duplicate observations cannot rebook
fills. In the loopback model fills execute at the order limit, so OpenOrder's
cumulative matched quantity is sufficient. Real fills require trade identifiers,
actual execution amounts and fee evidence before enabling live mode.

Ambiguous replies, 404, null, mismatched orders and invalid statuses retain risk.
Bounded recovery changes Unknown to UnknownHeld and blocks new placements.
Cancel acknowledgements do not release funds; a matching direct GET does.
On restart, a still-in-flight cancel becomes CancelUnknown through a durable
control record before any further network operation. An explicit retry may
cancel the same known order again, but never releases risk without GET evidence.
Terminal states ignore stale observations. Operator release is explicit, durable,
idempotent and makes no claim about venue cancellation. Journal auto-cut blocks
all placements; this engine does not automatically clear the hold.

Crash hooks are a separate feature. A hook announces a reached boundary then
waits under a watchdog so the test can SIGKILL the child. Tests check independent
venue POST counts and hard-coded balances, including a second restart. Baseline
preservation, signer vectors, malformed responses and budget checks accompany
the process scenarios. No performance claim is made before measurement.

The implementation is intentionally larger than the old 400-line PR budget:
the reviewable unit here is the complete order lifecycle. Existing modules are
retained; no general framework, new storage format or scheduler is introduced.

Validation of this integration used Rust 1.93.0 on Darwin 27.2.0 arm64.
`scripts/ci.sh` passed: 251 test cases including doctests and 10 engine process
crash scenarios, zero failures, two existing opt-in long tests skipped
(`random_differential_full` and `kill_full_matrix`). Layer probes rejected all
337 forbidden cases and accepted 25 controls. All-feature Clippy and cargo-deny
passed; the latter reports the documented duplicate digest-family versions.
The 10 engine crash scenarios also passed under `--release`.

A default-feature release binary was separately exercised against the mock:
10 collateral units, BUY 5 at 0.44, partial fill of 2.5 during cancellation,
then restart. Cash was 8.9, inventory 2.5, reservation zero, and the independent
venue recorded one POST. Setting the crash-hook environment variable did not
pause the normal release binary. Linux-only tests were not exercised on this
host; the documented rd001 name did not resolve. These checks establish this
loopback slice, not live compatibility, throughput or operational readiness.
