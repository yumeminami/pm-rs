# Paired paper order retention

## Problem and required behavior

The shared paper account and each counterfactual matcher retain every order.
Their 512-entry limits therefore stop new quotes after 512 historical identities,
even when no orders remain live. Replacing the account or matcher would release
cash incorrectly or reset queue position and consumed depth.

Retire only terminal order objects. Keep every active/waiting order, execution
row, settlement identity, cash reservation, market, queue and shadow depth. A late
finality or reversal must still apply to an archived order's execution. IDs are
never reused. The journal remains the complete order history.

## Mechanism and persistence boundary

After ingesting an input and before deciding, a new owner may compact when its
resident order count is at least 256. Initially target the newest 64 terminal
orders (zero at the hard 512-object boundary), then choose a cutoff that excludes
all unsubmitted waiting orders and never decreases the previous cutoff. An older
live order finishing below the prior cutoff may be retired even if it is among
those 64. Waiting orders may retain additional older objects. Remove all terminal
orders through that cutoff; active
orders below it remain resident. If nothing can be removed, do nothing. The hard
resident limit remains 512, including active orders and recent terminal orders.

The pure matcher exposes opt-in terminal retirement through a monotonic cutoff.
It refuses future submissions at or below the cutoff, including IDs it never
saw. The caller must therefore finish or submit every older waiting intent first.
Already submitted live orders below the cutoff remain matchable/cancellable.
Retirement does not touch lanes or depth; it validates that every lane-owned ID
still refers to an active order before mutating. Other matcher users retain their
existing behavior unless they explicitly call this API.

Record version 2 carries the cutoff and exact retired owner IDs. It applies in
the same durable input record as the following decisions. Replay validates and
applies the concrete retirement; resimulation also recomputes the selection.
Version 1 records never invoke automatic retirement. The new optional field is
absent from old records, and state/matcher encoding gains an extension only after
retirement. Existing journals and pre-retirement state digests remain unchanged.
Old executables must refuse version 2; downgrade after compaction is unsupported.

The owner retains a cutoff and cumulative archived count. Because successful
owner allocations are contiguous from 1 and `next_id` never decreases, an absent
ID through this cutoff is a known terminal order. Reversal can finish such an
order as an idempotent no-op while updating its retained execution and ledger.
Unknown/future IDs still fail. The owner plans on a clone and publishes only
after log sync; a crash after commit recovers retirement and balances together.
Existing finality transition rules are unchanged: provisional executions may
become final or reversed; final and reversed are immutable terminal states.

## Alternatives and limits

Raising limits merely delays exhaustion. Rebuilding matchers loses queue and
depth state. Keeping every filled order would still exhaust order capacity.
Automatically pruning all replayed old records would change historical decisions
and digests. A new input type would require callers to renumber recorded batches.
An explicit versioned operation in an existing input record avoids those issues.

Order retention alone does not archive executions or markets. The later
[settled-market archive](PAIRED_MARKET_ARCHIVE_RUNBOOK.md) removes eligible paid
markets and terminal rows; the resident 4096 execution, 128 market and 256
instrument bounds remain. It does not authorize live trading
or dropping real exchange evidence. Recovery still reads the complete journal.
Retention allocates bounded ID vectors and scans bounded maps on the single owner;
it adds no I/O, thread, wall-clock dependency or unbounded tombstone collection.

## Verification plan

- Keep preexisting digests, matcher behavior and old journal replay unchanged.
- Cross 512 and 1024 generated order IDs without resetting account or matcher.
- Compare live queue fills and depleted taker liquidity before/after retirement.
- Keep waiting IDs admissible, reject old/missing ID reuse, reject malformed
  retirement evidence without publishing changes.
- Finalize and reverse executions after their orders are archived; check cash,
  shares, fees and duplicate evidence against independently calculated amounts.
- Check recorded replay, policy resimulation, input retry and a real process kill
  after retirement commit but before owner publication, in debug/release builds.

## Operating the retained history

Retention is automatic on new `paired-apply` and `paired-serve` inputs. No config
change, extra input sequence, account reset or manual compaction is needed.
`paired-info` and controller INFO expose `order_retention`: `resident_orders`,
`resident_limit`, `allocated_orders`, `archived_orders` and `through`. The `orders`
object contains resident orders, not the complete lifetime history. Execution
inspection across settled-market retirement is described in that runbook. Full
historical order specifications, decisions and inputs
remain in the original verified journal segments. Do not delete old segments.

Reproduce active churn and process recovery with:

```sh
cargo build --release -p pm-engine --features paired-paper --locked
python3 scripts/smoke_paired_retention.py
# Optional compatibility proof against a saved pre-retention executable:
python3 scripts/smoke_paired_retention.py --legacy-binary /path/to/old/pm-engine
# ci_paired.sh also runs debug/release parity and the injected process kill.
bash scripts/ci_paired.sh
```

See [checked validation and remaining limits](evidence/paired-retention/README.md).
