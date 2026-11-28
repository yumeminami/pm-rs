# Executable order lifecycle

## Initial lifecycle (e0fd642, account format 1)

The first acceptance unit is a running trader and an independent venue process.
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

The pure ledger folds explicit execution terms and generic Provisional,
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

At 243007c these components passed 16 new tests (11 ledger and 5 venue). The whole
workspace passed 267 tests with the same two opt-in long tests skipped. Release component
tests, all-feature Clippy, core purity, dependency layering, debug/release
production lint checks, format and dependency audit pass. No new external
dependency is introduced. At that checkpoint, engine money-path integration and
authentic execution fee evidence were not complete, and the executable still
used format 1.

## Format 2 integration

New accounts use format 2. Order lookup updates order progress but never books
money. A terminal order with unaccounted matched quantity retains a limit-price
hold and blocks new placements until execution evidence accounts for it. Format
1 replay keeps the old loopback fold; its records are not silently migrated.

The `execution DIR FILE` command imports one normalized execution observation
from a trusted recorder/test fixture. It is explicitly an offline input boundary,
not an authenticated live exchange adapter. The record contains exact order hash,
instrument, side, gross collateral/shares, charged fees, execution ID, settlement
state, source and evidence ID. Missing amounts or fees fail validation. The
original bytes and their digest are committed as Reconcile, followed by one
atomic Trade decision. Reopen completes a surviving raw record offline; replay
verifies the decision against those same bytes and prior state. A contradictory
terminal result or changed economics is durably recorded as a blocking fault.

The live producer still needs to bind these records to authenticated evidence.
For CTF V2, the official [OrderFilled ABI](https://github.com/Polymarket/ctf-exchange-v2/blob/main/src/exchange/interfaces/ITrading.sol)
contains maker/taker filled amounts and an actual fee. The implementation in
[Trading.sol](https://github.com/Polymarket/ctf-exchange-v2/blob/main/src/exchange/mixins/Trading.sol)
settles that fee in collateral. Receipt identity, contract, order and block
finality must be checked before using it. A fee-rate hint cannot substitute for
that evidence. No live connection is enabled by the offline import command.

Order holds are derived from gross execution progress, including reversed
quantities, so reversal cannot recreate a resting order. Unconfirmed credits
remain unavailable. New reversals force a direct order lookup; increased resting
quantity stays blocked pending the later resurrection checks. Optional cash/share
fee caps reserve the outgoing fee asset before sending. Unexpected actual fees
or verified deficits are booked and trigger a hold instead of discarding money.

Each signed order hash belongs to exactly one intent, including terminal intents.
Otherwise two local IDs could book the same venue execution twice. Check this
before committing Prepared or sending, and again during replay. A terminal order
cannot regain a live remainder merely because a fill failed: a direct LIVE reply
with any remaining quantity retains the reconciliation hold and raises an alarm.

The summary's `executed_micros` counts every unique gross execution, including
reversals; `net_filled_micros` excludes reversals but is still before share fees.
Cash/inventory include provisional exposure. Available balances exclude incoming
provisional assets as well as order holds. `financial_pending` reports missing
execution amounts or an unresolved post-reversal order lookup. The ledger's
4096 execution rows retain terminal tombstones; reaching capacity records a
blocking fault. This CLI still replays one complete journal on each invocation;
rotation, snapshots and long-running capacity management remain future work.

Format-2 validation used Rust 1.93.0 on Darwin 27.2.0 arm64. Full `scripts/ci.sh`
passed with 281 tests and two existing opt-in long tests skipped, including 19
engine process scenarios. All-feature Clippy, production debug/release checks,
purity/layer checks and dependency audit passed. The empty-core negative probe
now also reclassifies sign/edge consumers so their dependencies remain legal
while testing the intended missing-core diagnostic: all 337 forbidden probes
were rejected and 25 controls accepted. The 19 process scenarios and the rest
of the engine/ledger/OMS tests also passed in release (48 tests total). Linux-only
checks were not executed on this host.

A separate default-feature release smoke used a normalized offline fixture:
BUY 5 at limit 0.44, cancellation with 2.5 matched, then exact gross collateral
1.00 and cash fee 0.02. Before importing the fixture, cash remained 10.00 and
the unaccounted fill plus fee budget stayed reserved. After import, cash was
8.98, inventory 2.5 and the hold zero. Re-import and restart were identical; the
mock recorded one POST. The crash-hook environment variable had no effect on
the default release binary. This checks the import/ledger boundary, without
establishing the authenticity of a live receipt or any performance guarantee.
