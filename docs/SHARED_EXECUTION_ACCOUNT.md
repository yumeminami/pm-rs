# One execution account owns orders and money

Design base `0c8c5fc`, 2026-11-29. The target remains plan section 2: the same
strategy, OMS, risk and ledger with only the bottom execution adapter changing.
The three existing owners now share order logic, but still own separate public
order maps and ledger fields and implement their own execution transactions and
reservation sums. Replace those fields with one concrete common account type.

## Ownership and transaction boundary

`pm-engine::account::ExecutionAccount<Data>` owns the private `PortfolioBook`
and private map of `Record<Data>`. Each record privately owns `pm-oms::Order`;
adapter metadata remains separate and mutable. The three real metadata types
are authenticated request/discovery information, manual model timing/fee bases,
and paired strategy order specifications. Generics avoid a fourth runtime mode
or three copies of the account implementation. There is no new external package.

Read-only ledger and order views remain available. Order observations can update
the managed order, but adapters cannot apply an execution directly to either
the ledger or the managed order. A normalized execution fact binds instrument,
order/execution key, exact amounts, finality and evidence. Projection is read-only
and grants no authority. Commit recomputes against the current account, validates
the projected result in a synchronous callback, then updates ledger and order
together. A callback error, identity mismatch, counter overflow or ledger failure
must leave both unchanged. No await, I/O, clock read or send permit exists there.

Existing durable decisions are checked before financial publication. Parse and
validate authenticated receipt metadata before committing money. Paper still
plans on a discardable state clone, so model fee-base and policy changes remain
atomic with their existing journal transaction. Cycle settlement must use the
same account transaction; it may not update the ledger alone.

Cash reservations aggregate across the account; share reservations are scoped to
their instrument. Discovery quantity/cursor and reconciliation context remain
explicit inputs from metadata. Format-1 history retains its historical ledger
and reservation override, with the common aggregation routine. Reservations accumulate in checked i128 arithmetic; availability is narrowed
only after subtraction, so a reserve sum larger than i64 can still produce a
representable negative balance. Verified negative balances remain truth and do
not turn into an implicit refund or discarded fill. Direct final settlement
remains immutable; reversal applies only where the canonical ledger permits it.

## Bounds and retained history

Keep existing limits and admission policies: paper and paired resident orders
are bounded at 512; the authenticated service still enforces 512, while its
historical standalone CLI fold is not given a new replay limit in this migration.
The account's maps allocate within their caller-selected limits; execution
projection uses fixed-size values and does not clone the account or its maps.
Existing bounded discovery work is retained. This is not a performance claim.

Keeping independent public maps beside a shared helper would still permit the
old split commits, so each real owner replaces both fields. The container starts
from opening balances rather than adopting a populated book with no bound orders.
Existing journals reconstruct it through the same admission/execution events;
there is no new serialization schema or migration file.

Retirement is explicit and monotonic. It removes only terminal orders without
financial evidence debt, keeps older active orders, and prevents identity reuse.
A late execution update without a resident order must be for a previously booked
key below the retirement boundary; it cannot introduce a new execution or a new
reserve. Retained rows and durable market archives continue checking immutable
terms and finality. Registered instruments, redemption and ledger retirement
remain explicit account operations; archived market authority stays with the
existing journal/archive owner.

## Verification and remaining work

Nine account tests cover transaction rejection before either side mutates,
canonical duplicate/finality/reversal handling, a stale preview, aggregate
reservations across instruments, ledger and order overflow, bounded admission,
discovery debt and late settlement after retirement. An authenticated regression
test rejects malformed receipt identities before changing ledger, order or
receipt-source metadata. Use the existing process oracles
and retained base executables for both journal writer directions, exact legacy
decisions, both paper models, paired state hashes, crash recovery and archives.

The shared automatic service/dispatch loop, authenticated multi-instrument
qualification, durable automatic sends, full revival/quarantine rules, real fill
calibration, sustained operation, Linux and planned release artifacts remain
required. This account is not a send permit and does not open production placement.

Final build and compatibility evidence is recorded in
[the shared account manifest](evidence/shared-account/validation.json), with
[scope and process reports](evidence/shared-account/README.md).
