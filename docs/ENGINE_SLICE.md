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

Validation of the first executable integration (e0fd642) used Rust 1.93.0
on Darwin 27.2.0 arm64.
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

## Execution accounting transition

The next account format separates order progress from execution money. A fill
has immutable actual collateral, gross shares and explicit fees in each asset;
neither the order limit nor a missing fee field supplies those amounts. The
edge must obtain authoritative amounts before marking a fill financially
complete. Fee rates alone are insufficient evidence of a charged fee. The
[current trade schema](https://docs.polymarket.com/api-reference/trade/get-trades.md)
does not include an actual debit/credit breakdown, and the
[fee documentation](https://docs.polymarket.com/trading/fees.md) describes a
schedule rather than per-fill settlement evidence. Unknown fees remain an
explicit reconciliation gap, never an implicit zero.

The pure ledger will fold explicit execution terms and generic Provisional,
Final and Reversed states. Provisional incoming money and shares count toward
exposure but cannot fund new orders; provisional outgoing amounts immediately
reduce spendable balances. Only a direct authoritative observation can finalize
or reverse a fill. A stream-only failure or confirmation requires a direct
lookup. A repeated update is a no-op, and conflicting direct terminal states
are errors. Fees reverse with the original execution. All arithmetic and both
trade/ledger state changes succeed together or leave both unchanged.

The account's execution index lives in a bounded BTreeMap in pm-ledger. Its
key retains the entire order-local execution identifier (up to 128 graphic
ASCII bytes). Capacity is supplied at construction; exhaustion refuses a new
row without changing money. Existing rows remain updateable at capacity. Final
and reversed rows remain as deduplication tombstones. Changed economics under
the same key are an error, including after terminal settlement. This pure
component allocates only within that row bound and performs no external I/O.

The engine owns the full (order, trade-id) map and journals raw evidence and
derived decisions before applying them. A terminal order must still accept
late execution and settlement evidence. Order lookup controls the resting
remainder; reversed execution quantities must not silently become resting
orders. Existing format-1 journals retain their documented loopback economics;
they must not be silently reinterpreted under the new accounting rules.

The first pm-venue trade boundary parses bounded REST pages without network I/O.
It selects the exact known order and validates that order's owner, wallet,
instrument and side. Maker fills use the matching maker allocation, never the
top-level taker's aggregate size or side. It accepts only enumerated legacy and
current status spellings. Pagination completeness is explicit; one page is not
absence evidence. The result is gross fill evidence, not a spendable ledger
entry. The caller must still resolve actual settlement amounts and fees. This
keeps the documented fee rate hint from silently becoming an actual fee debit.

These components pass 16 new tests (11 ledger and 5 venue). The whole workspace
passes 267 tests with the same two opt-in long tests skipped. Release component
tests, all-feature Clippy, core purity, dependency layering, debug/release
production lint checks, format and dependency audit pass. No new external
dependency is introduced. Engine money-path integration and authentic execution
fee evidence are not complete; the current executable remains format 1.
