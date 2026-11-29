# Continuous execution accounting (design before implementation, 2026-11-28)

## Required behavior

The persistent service must discover transactions, verify their finalized receipts,
book actual amounts/fees once, and refresh funds and authorization without an
operator stopping it to run one-shot commands. It must continue querying and
canceling while paused or while a receipt/RPC/key is unavailable. A missing receipt
never supplies money. A failed earlier receipt must not starve later transactions.
Production order placement remains subject to the existing closed live gate.

The existing `sync-trades` does up to 16 pages and 16 receipt rounds synchronously.
Putting that entire command in the owner loop would block control for minutes.
Instead add one bounded read worker, with one admitted operation at a time. The
owner still exclusively owns Engine, Writer, Account, decisions and send permits.
The worker receives immutable acquisition inputs and never changes money or
sends orders/cancels. It can fetch one trade page, one dual-provider receipt,
one balance round or one authorization round. Commands keep their existing
bounded synchronous paths; this is not a claim of real-time scheduling.

## Ownership and timing

The CLOB client is shared immutably through Arc, including zeroizing credentials;
provider URLs live only in the worker configuration. No new dependencies. Bounded
channels hold at most one job and one result. The owner admits no next job until
it has validated and committed the previous result. Channel send/receive provides
the happens-before relationship; no shared mutable account or custom atomics.
Worker shutdown drops admission and joins at most the current bounded network
operation (3 seconds for a page, 8 for RPC). Filesystem stalls during credential
loading remain outside that network deadline, as on the existing signing path.

Acquisition age includes time from owner dispatch until owner application, not
just network duration. Scheduler stalls cannot make old data fresh. Balance and
authorization evidence use the existing 8-second elapsed policy. A page/receipt
which outlives its acquisition bound is recorded as unavailable and retried later.
STOP still guards every order write and ends the owner; an outstanding read cannot
authorize a future write. Restart discards the worker and replays only committed
facts, starts paused, and creates a new acquisition worker.

Before authorizations, commit Begin with the exact finalized balance block and
generation. Load/sign the zero-amount challenge on the worker. If key/challenge
creation fails, commit a generation-bound Unavailable event; do not invent a
signature or RPC observation. This additional event invalidates authority and is
replay checked. A new successful read may qualify it later; runtime pause remains
independent. No automatic balance Resume: a latched prolonged outage still needs
an explicit current-session `resume-balances` approval and two healthy readings.

## Fair work and persistence

Round-robin eligible lanes: balances, authorizations, trade pages, receipts.
The `auto-strategy` build adds a fifth lane for reported external redemption
transactions, using the same receipt interval and eight-second budget. Pending
transactions rotate by stable request ID. A failed read leaves work pending and
visible in `maintenance.redemption_faults`; it cannot create a replacement request
or cash. See [the outbox contract](AUTOMATION_REDEMPTION.md).
Each has explicit intervals; page scans and receipt candidates rotate across
orders/transactions. Resume a persisted unfinished cursor, revisit completed
scans periodically, cap each scan pass at 16 pages and retain existing 4096-trade
per-order bounds. Cycles or page-bound faults back off while retaining the cursor
and holds. A nonfinal/unavailable receipt advances the scheduling cursor so another
transaction can run next. Local transient errors are not durable money changes.

Due orders for the same wallet, asset and cursor share one read (at most 512
orders). Each result is still validated and committed for its own order. The
fair scheduling cursor advances by the first selected order so interleaved assets
and cursors receive their turn. Canceled orders remain covered, and a newly signed
order cannot borrow the freshness of an already admitted batch. Coverage age uses
read admission time, including owner-side processing. INFO adds `scan_orders`
and the active `discovery_batch_orders` count.
[Batch contracts, recovery and remaining limits](AUTHENTICATED_DISCOVERY_BATCHES.md).

Discovery Start/Page/Fault and execution evidence/decision records retain their
existing formats. Completed receipts are idempotent; only receipt evidence supplies
amounts and fees. Balances are compared against the latest committed ledger at the
reported finalized block, including pending debits, when the result is applied.
Authorizations still require matching finalized balances and account identity.
Persistence or contradictory accounting failures terminate the owner rather than
continuing a partially failed writer. Ordinary peer/key unavailability keeps the
service alive and records a fault. Failed challenge construction immediately
invalidates authorization. Failed balance reads retain the existing cached-data
freshness policy (120 seconds), then hold funds; a prolonged outage latches pause.

The worker's timers, fairness cursors and diagnostics are ephemeral. INFO shows
the active lane, last attempt completion times, a bounded public fault code and whether
all known orders have a successful complete scan within 30 seconds in this process.
When maintenance is enabled, stale/incomplete scan coverage inhibits new placements.
Restart must obtain new coverage; history is not fresh authority. A completed
trade page chain proves availability, not absence of orphan orders or a complete
remote wallet reconciliation. Missing receipt/financial holds remain independent.
Finishing a cursor inherited from an earlier process does not establish coverage:
complete the tail for accounting, then start from the head before clearing the
scan gate. A failed/bounded pass also loses its head-coverage marker.

## Configuration and compatibility

In service config version 1, use the following object as the value of the optional
`maintenance` field (keep `socket`, `poll_ms` and the CLOB `transport` alongside it):

```json
{"version":1,"providers":["https://provider-a.example/rpc","https://provider-b.example/rpc"],"balances_ms":30000,"authorizations_ms":10000,"discovery_ms":5000,"receipt_ms":1000}
```

All intervals are 100–60,000 ms except discovery (100–30,000 ms). Use two distinct
validated origins, the account's immutable position ledger and wallet signer.
Maintenance requires authenticated account formats 4/5 and receipt-compatible
orders. Bind/validate both provider policies before scheduling. Old service
configs keep their existing behavior; omitting maintenance cannot erase durable
funds/authorization gates or bypass service pause. Enabling maintenance also
commits runtime enrollment; subsequent service starts require its configuration.
The enrollment flag is monotonic and replay checked, so removing a JSON section
cannot bypass the 30-second scan gate. Old runtime records omit this false field
unchanged; old readers reject the new action/field. INFO labels its presence.
`pm-ctl resume-balances SOCKET SESSION REQUEST_ID APPROVAL` does not resume runtime
placement; the runtime's explicit resume is still separate.
The account starts paused while these reads qualify. INFO's `last_completed`
records finished attempts, including failed ones; use the account's balance and
authorization gates and `scan_coverage_fresh` to assess current eligibility.

## Verification and remaining scope

Verify a real service through buy, automatic discovery/receipt, fee-aware balance
and permission refresh, then sell, using an independent CLOB/RPC oracle. Check
query/receipt idempotence, delayed earlier receipt fairness, slow RPC control
responsiveness, removed-key behavior, provider outages, stale scan coverage,
SIGKILL during acquisition/commit, replay and secret canaries. Exercise default
release and fault builds separately; keep old command/golden fixtures unchanged.
Continuous market feeds/strategy, independent pm-kill/heartbeat, rate-limit policy,
Linux/load/soak tests and live wallet/order qualification remain separate work.

Measured results and their limits: [maintenance evidence](evidence/maintenance/README.md).
