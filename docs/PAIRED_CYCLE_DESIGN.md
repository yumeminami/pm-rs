# Continuous paired paper markets

Status: implementation design, 2026-11-28. Extends the bounded paired experiment;
it does not grant live order, balance, transaction or redemption authority.

## Required behavior

Discover current/next aligned BTC/ETH five-minute markets by exact slug. Validate
both tokens, outcome order, condition, route, tick, minimum and end before admission.
Keep one account across windows. Expiry removes quote subscriptions, never positions
or pending debits. Resolution credits a paper account only after an explicit model
delay, and only once; a conflicting terminal outcome pauses the experiment.
Restart is paused, reconstructs everything offline, and reacquires live snapshots.
Operator pause remains effective while markets rotate.

## Evidence and units

Primary sources inspected 2026-11-28:
- https://docs.polymarket.com/api-reference/markets/get-market-by-slug
  `GET https://gamma-api.polymarket.com/markets/slug/{slug}`.
- https://docs.polymarket.com/api-reference/markets/get-resolution-state
  `GET https://data-api.polymarket.com/v2/resolutions?condition=0x…`;
  one bounded envelope, condition-grain rows, `status=resolved`, payouts in
  micro collateral per share in metadata outcome order. Misses return empty data.
- https://docs.polymarket.com/trading/positions/manage
  real redemption is a separate transaction with version-dependent routing.

This indexer is not finalized RPC evidence. Closed flags, probability 0/1 and elapsed
time do not prove a payout. Paper admission requires a resolved binary row with a
matching condition, two nonnegative payouts summing to 1,000,000, resolution time
after market end and no later than receipt, positive block and transaction/log
provenance. Unsupported/missing facts leave funds locked. The paper model explicitly
finalizes remaining simulated fills after the configured delay; it does not infer
venue settlement or model stochastic late rollback. Payout rounds down separately
per instrument. Fees remain recorded. Realized PnL = credited payout minus final
fill cash and fees; unresolved inventory is not profit.

## Mechanism and ownership

An optional cycle policy in paired sources enables empty initial market lists.
The initial account parameters stay fixed; admissions are recorded inputs extending
the market registry (128 markets / 256 tokens). Pure lifecycle reducers parse raw
bounded public responses during planning and replay. Identical retries cannot
change identity or double-credit. Existing journals without lifecycle inputs retain
their digest and behavior.

One public HTTP worker, request queue 1 / response queue 1, performs only allowlisted
GETs, no credentials, redirects or proxy. It never accesses account state. The owner
submits one bounded request at a time, consumes the response before scheduling more,
and records transport/parse faults as observations. Network delay cannot block the
control/event loop. Publication through Rust channels orders completed observations;
no custom atomics. Drop closes channels and joins within the existing HTTP deadline.

Update 2026-11-29: [resolution compatibility](PAIRED_RESOLUTION_COMPAT.md) versions
the parser to accept an optional type from validated standard CTF metadata, while
preserving policy 1 replay. It also adds explicit numeric-loopback CONNECT routing
for these fixed public HTTPS origins, retaining TLS and all deadlines. Direct
connections remain the default; environment proxy variables are ignored.

At an owner-loop boundary, a durable subscription replacement cancels removed
paper quotes and resets only changed book trackers. Retained workers and reference
history survive rotation; index assignment follows the new mapping before dequeue.
New workers start only after this record commits. Old queues are dropped, never
interpreted under another market. Restarts still use a new paused control session.
Selection and journal validation use the same sampled timestamp; a second clock
read between them could cross a quote/freshness boundary and reject the owner's
own subscription change.
Readers may block during bounded shutdown, so subsequent stale deliveries fail the
existing freshness checks. Model decisions require recent admitted metadata.

The core portfolio gets a generic terminal inventory redemption primitive. It
requires no provisional trades or inventory deficit, closes further new executions,
retains old execution identity/finality, and checks all arithmetic before mutation.
Both legs are applied on the owner's clone and become visible only after commit.

## Bounds and rejected alternatives

Retain 512 orders, 4096 fills, 128 market identities, 100,000 inputs and 64 MiB
journal. Stop at capacity; never reset cash, erase unresolved positions, or evict
deduplication evidence to appear continuous. This supports finite multi-window
experiments; segment rotation/archival is later work. No new dependency packages.

Update 2026-11-29: [paired log rotation](PAIRED_LOG_DESIGN.md) supersedes the input
and journal limits above. It preserves all events in bounded segments and performs
disk checks for retries outside a bounded fingerprint cache. Account state archival
was still outstanding at that milestone. [Terminal order retention](PAIRED_ORDER_RETENTION.md)
now also supersedes the lifetime 512-order limit: only resident objects are bounded
to 512. [Settled-market archival](PAIRED_MARKET_ARCHIVE_DESIGN.md) subsequently
extends execution and market history beyond those resident limits while retaining
historical identity and payout checks. Unresolved holdings still cannot retire.

Do not use the last reference price as settlement, synthesize sells to redeem,
restart the account per window, block HTTP in the serial owner, or silently switch
to another token route. Public response bytes are untrusted: bound before parse,
validate expected path/key, reject stale/future receipts, unknown payout schema,
duplicate rows and identity changes. Diagnostics use static errors.

## Validation

Independent numeric examples for winning, losing, split payout, fees, pending
executions, overflow, retries and late conflicts. Full two-window recorded-input
flow must preserve one account and resimulate identically. Real engine and control
processes with independent local HTTP/WebSocket peers verify discovery, rotation,
pause/restart, slow/malformed responses and post-commit crash recovery. Debug and
release plus old paired evidence parity. Public reads, if available, are evidence
of schema compatibility only, not profitability or fill calibration.
