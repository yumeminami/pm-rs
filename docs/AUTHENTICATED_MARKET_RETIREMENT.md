# Authenticated market retirement

## Contract

Automatic discovery must reuse the existing cash account after settled markets
leave its resident instrument and strategy sets. Raising the 128 market / 256
instrument bounds, discarding historical identities, and reopening an account
would not satisfy this requirement. Journal replay remains the authority.

Retirement is a serial owner transaction. A market must be resolved past its
settlement delay, have no reader binding, no unfinished orders or historical
financial work, and have zero terminal inventory. Both assets need completed
trade scans and fresh, matching two-provider balances after resolution. Converted
assets additionally need their verified conversion and exact strategy cost release.
All their orders and receipt-backed final executions enter the existing history
first. Unsupported non-receipt/reversed execution contexts hold retirement.

Set `market_retirement: true` in the maintenance configuration to enroll the
account. Enrollment is journaled and persists on restart; omitting the flag later
does not erase it. Earlier accounts keep their old journal protocol until enrolled.
New full scans record their head timestamp only after enrollment. An old completed
scan therefore cannot retrospectively qualify as post-resolution evidence.
Conversions after enrollment also advance the affected scan generations, so a
head pass begun before conversion cannot qualify retirement.

Conversions spanning several markets make those markets one retirement group.
No conversion is split or counted twice. All members must qualify together. Keep
at least one resident market until a replacement is admitted; when the primary
asset belongs to a retiring group, select a qualified surviving asset in stable
identifier order. Format 6 decisions are already explicitly instrument scoped.
The immutable opening record still identifies the original account; top-level
inventory summaries follow the current primary and the portfolio names each asset.

## Mechanism

Versioned history events bind a deterministic capsule digest. The existing
journal-derived, bounded-shard history store indexes the capsule by market,
condition, slug, instrument and conversion transaction. It contains metadata,
resolution, qualification views, scan state, strategy cost/taken facts, completed
redemption work and confirmed conversions. Publication follows journal commit;
failure poisons the owner and restart rebuilds from committed journal records.

Resident history retains only cumulative counts/digest, converted cash and a
minimum supported balance block. Execution cash/fees remain in their existing
aggregates. Per-asset execution projections, cost releases, taken flags, completed
work, scopes, books and registry entries leave together. Old balance cuts hold
qualification instead of reconstructing amounts from discarded resident rows.
No acquisition cost, cash debit or realized loss is erased from the journal.

An old order temporarily attaches one empty, closed inventory and public token
context from its verified capsule, then uses the existing historical order and
execution leases. The overlay is excluded from resident enumeration and cannot
register assets, send orders, create new fills or be copied into an automation
preview. Exact duplicate terminal receipts are still checked normally. Conflicting
or previously unknown fills remain durable rejected evidence and latch the normal
account alarm; they cannot silently create spendable money after retirement.
No old balance/authorization freshness is restored by this lease.

Discovery checks the verified cold index before any new admission. A collision
fails closed at the journal owner, including replay. A duplicate conversion is
verified against its original cold decision without crediting cash again.
Maintenance prunes retired scheduling entries only at its quiet boundary, after
the outstanding read result has been consumed. Reader bindings must already have
rolled over, so source indices cannot change underneath an outstanding frame.

## Bounds, alternatives and validation

One capsule covers at most 128 markets / 256 assets and the existing store value
and key bounds. The immutable journal and cold store grow with evidence; the
resident account and scheduler do not grow with completed windows. A backlog of
unresolved markets, unverified fills, unfinished conversions or conflicting RPC
evidence can still exhaust the fixed working set and hold trading. That is a
visible obligation to reconcile, not permission to evict financial evidence.

Keeping every converted asset resident fails sustained discovery. Reloading a
whole historical market for each order increases working state and accidentally
restores stale qualification. A single closed inventory overlay is smaller and
keeps the existing exact execution validation path. The historical index performs
bounded synchronous disk I/O at the serial owner; no worker or new send authority
is introduced. Malformed peer identities, cache tampering, changed receipts and
stale balance cuts must fail closed before publication.

Required evidence: shared-cash and fee invariance; full-registry rollover beyond
the old capacity; cold query/duplicate/changed/unknown receipt handling; identity
reuse refusal; primary rotation; multi-market conversion grouping; missing-proof,
inventory, scan, reader and cost guards; replay/resimulation equality; actual
SIGKILL before/after the retirement commit; continuous service rollover with
bounded scheduler maps. No FVM replication or production performance claim is
implied by these implementation checks.

## Review boundary (R12)

This slice exceeds the project's 400-net-code-line review guideline. Registry
removal, shared cash projections, closed order leases, replay and quiet-boundary
scheduling must change together: publishing only the removal would strand old
receipts or restore stale qualification. Review the ledger primitive, eligibility,
capsule transaction and lease modules separately, then the same-account process
fixtures. No dependency, thread, send authority or capacity increase is introduced.

`check_market_retirement` exceeds the 100-code-line function guideline because it
states one ordered closure proof across all affected owners before mutation.
`Capsule::capture` collects that proof into one deterministic digest. The long
account test keeps its before/after money, cold-query and replay assertions in
one scenario so it cannot pass by comparing independently funded accounts.
These are explicit review exceptions, not relaxed execution or validation gates.
