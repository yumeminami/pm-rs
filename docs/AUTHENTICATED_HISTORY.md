# Authenticated order history

Optional [closed-market retirement](AUTHENTICATED_MARKET_RETIREMENT.md) extends
this store with version-3 enrollment/retirement records. Its single closed asset
overlay allows these same order and execution leases to outlive the resident
registry; it restores no balance or authorization freshness.

Design before implementation; base `92f0e29`.

## Required behavior

One authenticated strategy account must create more than 512 lifetime orders
without resetting cash, losing historical identity, or ignoring a new execution
on an old canceled order. A terminal label, an empty REST page and elapsed GTD
time do not prove absence of future execution evidence. Live submission remains
held by the existing production gate. The resident strategy-order limit stays 512.

## Ownership and persistence

Retirement is an explicit journal event containing the SHA-256 of the canonical
capsule. Before removing an order, reconstruct and compare its entire derived
context with that digest: input, signed hash, public
request bindings, lifecycle, exact risk revision/counters, discovery and strategy
metadata. Initially retire only terminal, zero-hold, debt-free contexts, with no
linear reservation or unresolved delivery. Preserve a monotonic retired-ID floor
and the journal writer's global Prepared identity index. New preparation cannot
reuse a retired unsigned or signed ID.

The authoritative history remains the journal. Reuse the verified shard-cache
mechanism with a separate authenticated-history namespace. It has bounded shards,
bounded values and bounded resident value caching. Expected lengths and hashes
are reconstructed in owner memory from the journal, never trusted from a disk
checksum file. Allow replacement only against the exact prior value hash; bind
prepared cache changes to that store instance and revision. Missing, replaced or
corrupt cache data stops the owner; restart rebuilds it from the journal.

A historical order can still acquire financial debt. Keep its complete context
in the verified store and aggregate its cash/share holds in the same execution
account. To process new evidence, temporarily attach exactly that verified order,
subtract its old historical hold, use the existing order/ledger transaction, then
detach it and add its new historical hold. No strategy action or caller-visible
result occurs while this temporary context is attached. This avoids making a
burst of late historical fills consume all resident strategy slots. The context
contains no signing credential, signature body or send permit.

The history summary binds counts and successive capsule digests. It also retains
bounded pending receipt/reconciliation work. All arithmetic is checked; exceeding
a bound stops new placement, never drops debt. Account snapshots copy this data,
not file handles or mutation authority. Legacy journals with history disabled
keep their original summary/digest and replay behavior. An explicit new history
record makes unsupported older readers refuse the upgraded history.

## Discovery and late execution

History-enabled accounts scan by wallet/asset/cursor, not once per historical
order. The worker returns a bounded sanitized page, including order hashes and
allocation identity. The owner resolves known hashes against resident state or
verified history and validates owner, wallet, asset and side before applying any
allocation. Unknown orders retain the existing non-adoption behavior; detecting
and adopting external orphan orders is separate work.

Keep an independent durable cursor and process-local freshness proof per asset.
A scan in progress or fault holds new placement globally. A restart requires a
new complete head pass; a persisted tail is not freshness authority. A complete
scan does not delete historical identities or discharge known unbooked trades.
Empty/unchanged pages do not hydrate or rewrite every old order. New trades or
changed trade evidence update the exact archived context; only verified receipts
move money, through the existing accounting transaction. Pending historical
receipts participate in fair scheduling alongside resident orders.

Retirement happens only at a quiet owner boundary, with no read job referring to
an evicted context. Journal commit precedes publication. A crash during a partially
processed read or cache update replays the committed prefix; it cannot recreate
POST authority or count a fill twice. On an I/O or contradictory-state error,
terminate the owner rather than continuing a partially published transaction.

## Limits and acceptance

The existing instrument and execution limits remain until their own authenticated
retention paths are implemented. This work does not establish unlimited disk use,
bounded lifetime replay, live venue acceptance, full revival/quarantine policy or
72-hour operation. Cache mutation and reconstruction run on the serial owner and
can allocate and perform bounded disk I/O; no new worker or custom atomics.

Acceptance must create over 512 cumulative signed orders in one account, keep
resident strategy contexts bounded, discover a late fill on an archived canceled
order, retain its hold until the receipt, and book the receipt exactly once across
restart. Include wrong-identity/changed-history rejection, cache corruption,
interrupted publication, legacy replay and resimulation, plus Debug/Release and
supported feature builds. Test the entire connected service path before claiming
that authenticated retention is enabled.

## Runtime integration and resource bounds

With `auto-strategy`, starting maintenance on a bound automatic account commits
`Enable` once. Manual accounts retain their original per-order discovery path.
Enable preserves known trades and receipts, clears old per-order cursors and
requires fresh full scans for every instrument. Every new signed preparation
advances its asset's generation; an earlier scan cannot authorize that order's
subsequent replacements. No persisted timestamp grants process-local freshness.

At quiet boundaries, a resident count of at least 256 triggers retirement of up
to 32 eligible contexts. The strategy limit remains 512; at most one verified
historical context can be temporarily attached, and no planning snapshot or new
insertion is allowed until it is detached. Cold debt contributes to the same
cash and per-asset share holds and to `financial_pending`.

Each scope page contains at most 1,000 allocations and each committed history
record at most 950,000 bytes. One planned page changes at most 4 MiB of capsule
bytes. Pending cold receipt/reconciliation queues are each capped at 4,096;
new CLI discovery work checks the receipt bound before committing. Each cache
shard/value is bounded by the verified store's 4 MiB limit. Exceeding a bound
refuses work; no capacity policy discards identity, holdings or unbooked debt.
Asset scans allow at most 16 distinct pages per pass and require a result within
three seconds, including owner commit. A fault holds placement and restarts from
the head. These bounds do not bound total journal/cache disk use or full replay.
On enabled accounts, `sync-trades` also records asset-scope passes and then
settles the selected order. It never starts a separate cold per-order cursor
that the continuous asset scheduler could leave unfinished after a crash.

The `history` summary reports cumulative retired orders, capsule revisions,
pending work and durable scopes. Maintenance reports `scan_assets`,
`retired_orders` and `scan_coverage_fresh`. Old readers can still read accounts
before Enable; afterwards they must refuse the new event. `info` and
`auto-resimulate` rebuild history without credentials or a network client.

R12: this change spans risk/OMS restoration, common holds, verified storage,
venue allocation identity and the serial owner. Those parts implement one late
execution transaction and cannot safely be enabled separately. No new general
archive framework or submission path is added. Deterministic owner tests are
separate from the continuous-service acceptance in
`scripts/smoke_automation_service.py --history` and `scripts/ci_auto.sh`.

The local Debug and Release 520-order acceptance now passes; see
[results and remaining gates](evidence/authenticated-history/README.md). Recovery
reuses bounded, value-checked serde_json encodings to meet the existing deadline;
the complete state hashes and policy resimulation remain unchanged. This cache
is local to one recovery call and does not enter account snapshots or the journal.
See [encoding contracts](RECOVERY_ENCODING_CACHE.md) and
[fixed-corpus parity](evidence/recovery-encoding/README.md). The measured recovery
work is part of closing this integration gate, not a production qualification.
