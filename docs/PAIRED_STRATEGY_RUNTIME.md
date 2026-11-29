# Shared-account strategy runtime design

## Destination and current baseline

Base `69a4488` has source-backed offline decision components but no automatic
paired strategy service. The full destination remains the rebuild plan: one
account, all unresolved markets, paired Up/Down books, reference histories,
effective parameter versions, strategy decisions, risk, execution and settlement,
durable recovery, recorded-input resimulation, and eventual qualified live use.
This work must not simulate a shared account by funding two independent accounts.

The existing paper v1 path and its replay rules stay available. The new strategy
runtime uses a distinct opening/event schema and one writer/owner. It reuses the
pure matcher, strategy functions, risk amount rules and existing trade settlement
algebra. Legacy single-instrument journals are not silently reinterpreted.

## Shared money ownership

Add a pure `PortfolioBook` under `pm-ledger`. It owns exactly one cash asset, one
inventory asset per registered instrument, and one bounded execution identity
index for the entire account. It composes the existing `Trade::observe` with a
temporary cash/instrument view. On success it commits the shared cash, selected
inventory and trade state together; on any error none changes. The existing
single-instrument ledger API and arithmetic remain unchanged.

An execution key binds its instrument permanently. Reusing the key for another
instrument is rejected even when amounts match. Provisional cash debits reduce
every instrument's available funding; provisional incoming cash and shares remain
unavailable. Duplicate finality cannot duplicate credit. Real verified deficits
remain representable and block new risk; they are not dropped as invalid fills.

Opening balances and capacities are explicit. Later instrument registration adds
zero inventory and cannot reset an existing position. No identity or terminal row
is evicted. Runtime order reservations must also be account-wide, including active,
submission-pending and cancellation-pending orders across both outcomes/markets.
The source's hypothetical cancel deadline must never release a real uncertain
exchange reservation without evidence.

## Strategy/execution sequence

Use the pinned r4 policy version and explicit effective parameters. Evaluate the
source's maker Up, maker Down, taker Up, taker Down order, applying each reservation
or execution result before the next step. Apply the instrument's placement grid
and minimum size without rounding funding requirements down. Preserve same-price
maker order/queue identities. All matching shares the authoritative account.

Model refresh, quote window and reference coverage must be part of the runtime,
not inferred from an order candidate. Require both outcome books and causal
Chainlink/TWAP histories; missing/expired input cancels quotes and inhibits new
orders. Pending takers retain their decision limit, reevaluate on maturity, and
become FOK execution requests. Mark taken only after actual simulated execution.
Apply submission/cancel latency once, using the recorded owner clock.

## Persistence and recovery

Record raw/normalized source inputs, parameter/model identity, concrete strategy
decisions and the resulting state digest. Plan on a bounded clone, commit before
making the transition visible, and recover committed transitions exactly once.
Recovery applies recorded decisions; it must not ask today's strategy to invent
replacement orders. Strategy resimulation is a distinct offline operation that
reruns the pinned policy on recorded inputs and compares decisions, without I/O.

Restart pauses the account, cancels simulated outstanding quotes and requires
fresh coverage. Public stream gaps fence queued stale books/reference updates.
The service retains the existing control socket authorization, STOP fence and
bounded journal/queue behavior. It must not construct signing or live send authority.

## Acceptance and remaining scope

First verify shared cash/inventory and finality invariants independently of the
strategy: cross-instrument debit, provisional-credit exclusion, rollback, immutable
execution binding, exact-once finality, and capacity/overflow atomicity. Then use
independent processes and fixed source inputs to demonstrate automatic paired
decisions, global holds, matched fills, restart recovery and identical offline
replay/resimulation. Keep source-comparison and legacy paper gates intact.

Authenticated reference ingestion, paired market subscriptions, market discovery/rollover,
resolution/redemption, current parameter provenance, real-fill calibration,
resource/soak qualification and live gates remain required. Report each completed
part at its actual scope; a new account type alone is not a working strategy.

## First executable runtime boundary

The `paired-paper` feature now executes the full model → ordered decisions → shared
reservation → matcher → provisional ledger → explicit finality path on recorded,
normalized inputs. Its bounded batch owner provides init/apply/info/resim commands.
This batch mode is a reproducible strategy experiment. The optional
[paired-stream service](PAIRED_STREAM_RUNBOOK.md) connects live inputs to the same owner.
It needs no new dependency. An append-only bounded journal was chosen over a
second database or two independent single-instrument paper owners.

Each event records the input, concrete policy operations, changed execution rows
and resulting digest. Recovery does not call the policy. It reconstructs the
versioned paper matcher and verifies execution rows and state against the record;
changing matching semantics requires a new schema/reader, not silently accepting
different fills. Resimulation additionally reruns the pinned policy and compares
every operation. Exact event retries are no-ops; conflicting retries fail. A failed
later event does not roll back previously committed events in a batch.

The current owner allocates and clones bounded state per event. It is synchronous
and may block on file reads/fsync; it makes no latency or throughput claim. Limits
are 128 resident markets, 256 instruments, 512 resident order objects, 4096 resident executions,
3600 observations per reference series, 4096 journal segments of at most 64 MiB each,
16 MiB/4096 events per input file and 950000 bytes per journal payload. Capacity
fails closed and never forgets an execution identity or outstanding inventory. Input identity
checks use a 4096-entry cache with immutable-log lookup for older retries. The
[cycle policy](PAIRED_CYCLE_RUNBOOK.md) adds market discovery and paper resolution;
[effective parameter revisions](PAIRED_PARAMETERS.md) are explicit runtime events.
The optional [cash-budget profile](PAIRED_BUDGET_TAKER.md) selects typed budget
intents in the existing matcher. Its parameter event is an explicit discriminator:
pre-adapter paired readers refuse it. Legacy share orders keep their original
decisions and digests; the matcher model itself is unchanged.
The current deployed parameter file and real fee provenance still require external evidence.

[Order retention](PAIRED_ORDER_RETENTION.md) removes terminal order objects from
the owner and matcher when resident history reaches 256, targeting the newest 64
terminal orders while preserving active/waiting orders. Full history remains in
the journal; executions are not evicted. Version 2 event records include concrete
retirement evidence. Version 1 replay retains its original behavior and digest.
New inputs can continue an old journal; old executables refuse it after the first
version 2 record. INFO `orders` now means resident objects, and `order_retention`
reports resident, archived and lifetime allocated counts. Control `order_count`
also means resident objects; its displayed order window remains limited to 64.

[Settled-market archival](PAIRED_MARKET_ARCHIVE_DESIGN.md) adds version 3 records
that bind a canonical capsule derived from paid resident state. A verified derived
disk index supplies old identities and terminal facts after those objects leave
memory. Cash, cumulative PnL and lifetime execution IDs continue in the same account.
Version 1/2 prefixes keep their previous replay semantics; old readers refuse
version 3. The runbook describes historical inspection and remaining resource bounds.

See [the runnable contract and example](PAIRED_PAPER_RUNBOOK.md). The streaming
owner appends a session start, obtains fresh coverage, then accepts an explicit resume.
Reopening an offline timeline does not advance its clock or invent a restart.

## Current reference feed migration

Checked 2026-11-28: official documentation specifies PolyBolt at
`wss://ws-live-v2.polymarket.com/ws`, CLOB authentication plus a separate Chainlink
key for Chainlink prices/TWAP, an authentication acknowledgement before subscription,
and provider confirmation. The wire channels are `price.crypto` and
`price.crypto.twap`; channel sequences include snapshots and reset on reconnect.
The optional `paired-stream` adapter rejects provider fallback, gaps and dropped
frames, preserves exact decimal price text and normalizes explicitly.
Authentication frames never enter its input journal. These network capabilities
are separate from the offline batch commands; see the streaming runbook.
[Protocol](https://docs.polymarket.com/api-reference/live-data/overview),
[migration](https://docs.polymarket.com/migrate/rtds-to-polybolt).

The pinned Python source uses legacy RTDS. That is policy provenance, not proof of
current feed compatibility. No legacy retirement date or captured legacy TWAP
scaling has been established here. The offline inputs are explicitly normalized
price micros; they are not represented as authenticated provider evidence.
