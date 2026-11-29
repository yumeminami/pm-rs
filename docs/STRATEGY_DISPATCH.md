# Shared strategy dispatch

Design base `ebe45e0`, 2026-11-29. The required end state is plan section 2:
the same strategy, OMS, risk and ledger with a paper or authenticated execution
adapter. Sharing account types alone does not meet that requirement.

## Decisions and ownership

Move the ordered Up-maker, Down-maker, Up-taker, Down-taker loop into one runtime
module. Every lane reads the current authoritative account after the preceding
operation. The paper implementation retains its matcher and existing journal
semantics. The authenticated implementation borrows the engine account and
uses its signed transport; it must not construct a second paper account or copy
its invented balances. Market/reference histories and strategy order metadata
own no funds.

Waiting takers are unsigned reservations in the common execution account. They
are distinguishable from exchange orders: discovery, cancellation and recovery
must never send their identities to the exchange. Consuming a waiting taker
releases only that unsigned reservation. Sent orders retain risk until actual
order/execution evidence permits release; a cancellation deadline is not proof.

Record source input and concrete operations before acting. An authenticated
placement still passes the existing qualification gates, signing, PrivatePrepared
commit and typed SendPermit. Recovery applies committed facts and operations,
never calls policy or resends. A crash between a planned operation and Prepared
must not manufacture exchange authority. Preserve allocated identities, pause
on restart and require fresh inputs before another decision cycle.

## Explicit execution semantics

Legacy paper profiles keep fixed-share FOK behavior and exact replay bytes.
The authenticated owner supports an explicit [V3 budget profile](AUTOMATION_BUDGET_TAKER.md).
Its target/minimum shares and possible received inventory are different
quantities. This profile opts into nominal share targets and hard cash controls;
there is no assumed minimum execution price or hard received-share ceiling.
Without that selection V3 automatic taker proposals remain held with a recorded
reason. The paired adapter rejects this extension until it has an explicit cash
execution model; its fixed-share simulation cannot validate budget performance.
V2 fixed-share FOK and V3 maker GTD retain their existing execution semantics.

Planning uses a fallible, bounded snapshot of the authenticated account data.
It copies no writer, clock lease, credentials or send permit, and refuses legacy
linear reservations. One input plus its concrete decisions and before/after
digests is committed before publishing the preview. Recovery applies recorded
operations; explicit resimulation runs policy on the same prior account data.
The service dispatches at most one network action per iteration. Each planned
order remains unsigned until the existing PrivatePrepared transaction upgrades
that exact reservation. Its own hold is excluded before clipping qualified
funds, never added back to a clipped zero budget.

## Verification and full scope

Demonstrate policy-driven signed requests from recorded inputs, both legs sharing
real account reservations, independent receipt money, cancellation uncertainty,
pending-taker consumption, explicit budget FOK behavior and crash recovery without
resend. Compare unchanged paper scenarios with retained executables, and compare
new paper/authenticated decisions under equivalent evidence. Recovery must work
without credentials; policy resimulation is separate and network-free.

Connect the authenticated owner to the existing streaming sources and control
loop, including input gaps, pause/restart and qualification. Fixed registered
markets are the first routing case; discovery-driven registration/rollover is now
connected by `AUTOMATION_CYCLE.md`. Full quarantine and revival, real execution calibration, sustained operation, Linux and the
remaining planned release roots remain part of the full goal. Production
placement stays held until the existing live qualification requirements are met.

## Current interface and remaining integration

The `auto-strategy` feature implements the shared valuation/decision loop,
authenticated account adapter, journal transaction and explicit dispatch command.
It has no paper matcher, independent balance or alternate signer. Enrollment
requires format 6, no prior orders/executions, exact instrument coverage, an
equal opening-cash declaration, and `optimistic: false` in the existing paired
configuration schema. Source histories are bounded at 3,600 points per series;
resident orders at 512. Reaching capacity holds new proposals.

```sh
pm-engine auto-bind DIR STRATEGY.json
pm-engine auto-apply DIR EVENT.json
pm-engine auto-dispatch-clob DIR CLOB.json
pm-engine auto-resimulate DIR
```

`auto-bind` records a public random salt namespace and starts paused. An event
contains `sequence`, `at_ms`, and `input`; the supported inputs are `reference`,
`reference_gap`, `book`, `book_gap`, `clock`, `pause`, `resume`, and `restart`.
`book` has a market ID, leg, source timestamp and full bid/ask level arrays.
Every accepted event commits concrete decisions and both state digests.
`auto-apply` sends nothing. `auto-dispatch-clob` explicitly advances to checked
current local UTC and performs at most one eligible placement or cancellation.
New placement cannot use a stale or future recorded book. All existing funds,
clock, metadata, signing and production gates still apply. Manual `place` calls
cannot bypass the enrolled strategy. INFO includes the last decisions, reasons,
source sequence, pause flag and `unsigned` status on planned orders.

`info` and `auto-resimulate` do not change pause state or submit anything. The
explicit dispatcher remains available for recorded-input experiments. The
[continuous authenticated service](AUTOMATION_SERVICE.md) now connects `serve`
to the existing reference/book workers. It commits `restart` before accepting
new data, abandons unsigned work, queries sent orders, and requires explicit
resume. Stream enrollment requires source-provenance records thereafter; direct
normalized book/reference injection is rejected. Dynamic rollover now uses the
recorded cycle inputs described in `AUTOMATION_CYCLE.md`. Retirement beyond the
resident bound and per-asset parameter updates remain
integration work. None of these gaps is removed from the full project goal.

R12: this change exceeds 400 net lines because the two actual runtime adapters,
unsigned reservation admission, durable replay and sender guard form one
reviewable behavior. The pure shared loop and data records were moved from the
paper module; the new trait has both paper and authenticated implementations.
