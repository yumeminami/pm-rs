# Paper execution design (before implementation, 2026-11-28)

## Required behavior

The existing service can ingest public books and execute/settle fixture orders,
but cannot yet run a credential-free paper account against those books. Add a
paper mode to the same pm-engine executable and control protocol. Its durable
opening identifies it as simulated; a live loader must reject it. Paper code
never constructs a signer, authenticated client, order transport or send permit.
Unknown configuration fields, including credential paths, are errors. Public
market reads use the existing bounded reader. There is no automatic strategy in
this change: unsigned operator/strategy intents enter the paper execution path.
The original dual_mm/WVM source remains required for a faithful strategy port.

This is the execution component needed by the plan's paper/resimulate workflow,
not a claim that strategy resimulation or calibration is complete. Keep the full
goal, including the plan 4.5 calibration and live qualification gates, open.

## Ownership and reuse

A single paper owner retains the existing journal writer lock, processes control
and immutable market deliveries, plans a deterministic state transition, commits
its input plus decision digest, then applies it. Offline info/replay only folds
committed records and never reads a clock, opens a socket or reconstructs an order
permit. Crash after commit must recover the transition exactly once. Restart
records a new paused session, cancels old simulated orders and requires a fresh
book; downtime is explicitly a coverage gap, not inferred fills.

Use the existing pm-ctl framing, peer credentials and limits. Reuse pm-oms order
states, pm-risk reservation semantics and pm-ledger's provisional/final/reversed
execution ledger. A pure matching module belongs under pm-oms for this stage;
it has no source JSON, clocks, I/O, randomness or third-party dependency. Paper
accounting composes it at the program layer. Do not add another workspace package
just to rename that module: the default graph is already at its 100-package cap.
The planned standalone pm-sim packaging remains an explicit later decision.

Paper is an explicit experimental build feature depending on market-stream;
neither the default feature set nor its dependency limit changes. The enabled
graph already needs the documented dependency exception before promotion.

## Matching model

All prices/amounts use existing integer pips/micros. Accept GTD share orders and
FAK/FOK share orders or BUY budgets. Validate token, tick, size and expiry before
reserving. Cash-buy budgets are gross collateral targets, not share quantities.
Post-only rejects an immediately marketable order. Reject self-crossing orders.
Order/receive ordering and logical time are explicit inputs.

An incoming marketable order walks visible opposite levels in price order,
bounded by its limit. FAK cancels an unfilled remainder. FOK preflights the whole
size/budget and changes no depth or money if it cannot fill. GTD may rest its
remainder. Simulated takers deplete a shadow depth: an unchanged public quote
does not replenish consumed liquidity. A source increase adds only the increase;
a decrease caps remaining depth. A new connection resets depth and all quotes.
Tiny fills whose SELL collateral rounds to zero are not executed. BUY collateral
rounds up and SELL collateral rounds down to integer micro-units.

Resting fills require sized public trade prints, not a changed midpoint or quote
disappearance. Each print's volume is shared across our orders in price/time
order. For conservative queueing, the displayed volume is ahead of the first
quote. Later positive depth increments join behind existing quotes; cancellations
of unknown external orders do not advance the queue. Own cancellations remove
their exact queue segment. The optimistic queue assumes no external queue ahead.
Both profiles preserve FIFO for our same-price orders and never allocate more
than one print's volume. Neither profile is a statistical confidence interval.

The public API exposes BUY/SELL on last_trade_price but does not define a unique
execution id or consecutive source sequence. Interpreting its side as aggressor
is a model assumption consistent with the official example (SELL at the bid),
not a verified account-trade contract. Missing-size prints cannot create fills.
Repeated/ambiguous public events and missing upstream data limit calibration;
local receive sequence only provides once-per-record processing. Do not label
the resulting PnL as execution truth.

## Money, timing and finality

The opening requires explicit maker/taker cash-fee rates, submission/cancel
latencies, settlement delay, seed and rollback parameters. No market fee default
is presented as a current exchange schedule. Accumulate the fee basis per order
and liquidity role; charge only the increase in the rounded cumulative fee.
Risk reserves the worst gross BUY cost plus bounded fees, or SELL shares.
Provisional incoming shares/cash are exposure and cannot finance another order.
Keep execution ids and terminal rows so repeated finality cannot duplicate money.

Order arrival, cancellation arrival and expiry are explicit scheduled facts;
cancel can lose to a fill before its deadline. Early fills can settle after the
configured delay. Last-minute fills wait for an explicit paper resolution input
and use separate configured rollback rates for profitable/unprofitable outcomes,
as required by plan 4.5. A deterministic, recorded draw selects the modeled
outcome; it is simulation, not entropy or chain confirmation. Reversal changes
the existing execution once, does not create another order and does not re-post.
Calibration status remains uncalibrated until real-fill evidence supports it.

Market data faults/FeedGap cancel simulated quotes and inhibit new orders until
a fresh snapshot. Record a coverage gap: no fills during missing observations are
invented. A tick-size change cancels resting orders before new prices are used.
The runtime separates operator pause from feed readiness. It starts paused;
public data and pending settlement may continue while paused. No public print
alone changes a live account's balances.

## Persistence and bounds

Paper openings and event records have a distinct payload discriminator, schema
version and deterministic decision digest covering config, clock/session,
market projection, shadow depth, queues, every order/execution and balances.
Use existing PMJ1 framing/CRC/commit behavior. No signing hashes or signatures
are fabricated for paper orders: identity is the local intent/order key.
Reject foreign/mixed records and forged decision digests on replay.

Retain at most 512 orders and 4096 executions per account, 1024 observed levels
per side and the existing 128 KiB/64-slot stream limits. Queue segments are
bounded by the number of retained orders and coalesced external-volume segments.
Record size is bounded before append. No silent eviction or drop-and-continue.
The reference path may allocate/clone bounded structures; no latency, zero-copy
or production-capacity claim precedes measurement. Journal growth and replay
cost remain explicit operational limitations.

Implementation bounds: one segment and a conservative 64 MiB append/replay cap;
no automatic rollover. Clock samples are processed at most every 100 ms when no
other input advances the owner. BUY share reservations include up to 4096 cash
micros of per-execution rounding cushion plus fees. Matching arrivals use the
processing clock, and a print cannot fill an order created after its source time.
Expiry suppresses delayed arrivals rather than inventing pre-expiry fills.
The runtime clock uses monotonic elapsed time anchored to startup UTC; it is not
exchange-clock qualification. The manual resolution input chooses the late-fill
model outcome but does not redeem positions. See [runbook](PAPER_RUNBOOK.md).

## Acceptance

Use an independent Python peer/reference with exact Decimal arithmetic. Exercise
both queue profiles, shared print volume, FIFO, quote cancellation, shadow depth
depletion/replenishment, partial GTD/FAK, FOK atomic refusal, budget improvement,
latency/cancel races, insufficient funds, provisional-credit exclusion, fees,
early confirmation and outcome-conditioned reversal. Snapshot/clock/print inputs
must reproduce identical decisions across restart and offline replay.

Run actual engine and pm-ctl processes with public-loopback WebSocket peers.
Validate pause/resume/expiry, stale sessions, FeedGap, fresh snapshots, credentials
rejection, foreign journal rejection, real SIGKILL at commit boundaries and no
order-network traffic. Preserve the existing live/maintenance/stream test suites.
Report skips, unknowns and the absent strategy/calibration evidence explicitly.

Primary schema references: [official real-time reference](https://docs.polymarket.com/market-data/realtime-data)
and [official SDK bindings](https://github.com/Polymarket/ts-sdk/blob/main/packages/bindings/src/subscriptions/clob.ts).
The SDK documents empty optional decimal strings; normalization must account for
that without changing already recorded legacy parser decisions during replay.

## Severe public-evidence Paper profile

The evidence matcher accepts `"stress": "severe"` inside the order timing
object. Use this option in an external Paper service's `timing` or an offline
Polymarket evidence replay's `evidence_execution`. A run can use the same
strategy parameters and a separate journal for a standard-versus-severe
comparison. The external status endpoint reports `execution_profile`.

For example, the following timing object imposes the severe profile:

```json
{
  "arrival_ms": 2000,
  "maker_lifetime_ms": 3000,
  "cancel_ms": 1500,
  "stress": "severe"
}
```

- Arrival takes at least 2,000 ms. Cancellation takes at least 1,500 ms. A
  resting order can still trade before its simulated cancel arrives. Original
  market expiry still applies.
- Arrival needs public depth at most 750 ms old. A Taker requires at least
  eight times its quantity in unconsumed executable depth at or within its
  original limit and requests a full fill. Thin or stale depth releases the
  reservation with a terminal reason.
- A Maker joins behind public queue volume and an extra order-sized allowance
  for unseen volume. Sized public trades at or after the order's arrival
  must consume that queue. Quote changes alone provide no execution.
- Every execution pays the configured venue fee and a 2¢ per-share surcharge.
  Reservation includes the surcharge. Severe fills earn no simulated rewards.

Omitting the option retains the prior matching rules and journal encoding.
A Polymarket manager-backed strategy that still uses historical Maker samples
cannot use the evidence profile directly. Run it against a tape with causal
depth and trade evidence. These are adverse assumptions for testing execution
sensitivity. Their relationship to a specific live account can be measured by
comparing timestamped intents, cancellations, and fills.
