# Retain authenticated terminal executions outside the resident ledger

Design before implementation; base `6112930`.

## Required behavior

A history-enabled automatic account must accept more than 4,096 lifetime
verified receipt executions without reopening cash, changing fees, losing the
finalized block anchor or treating an old receipt as a new fill. Keep the 4,096
resident ledger limit. Manual accounts and journals without the new retirement
event keep their existing behavior and digest bytes.

Only a Final execution with its already-verified receipt anchor is eligible.
Provisional and normalized inputs remain resident. A canceled order does not
prove that all of its executions have arrived; order retirement and execution
retirement remain independent. Instrument holdings, market qualifications,
capital redemption and bounded lifetime replay are separate requirements.

## Mechanism and ownership

Use the existing serial owner and journal-derived verified history store. Add an
immutable execution capsule containing the complete execution key, account
identity, instrument, side, gross amounts, fees and finalized block number/hash.
A version-2 history event binds the exact capsule digest. Derive and validate the
capsule from the current ledger and receipt-anchor map before committing; publish
the cache before publishing removal from the account. Any publication or lookup
failure stops the owner. Restart reconstructs the cache only from the journal.

At a quiet maintenance boundary, when the resident ledger has at least 2,048
rows, retire at most 32 eligible rows in deterministic key order. Remove each
receipt anchor together with its execution row. Keep all cash and inventory
assets, fees, provisional holds, order counters and the global execution revision
unchanged. The history summary adds a count and hash chain only after the first
execution retirement. Earlier state hashes remain unchanged. Old binaries must
refuse the new event, not partially replay it.

Receipt rows also supply historical balance cuts and strategy cost. Preserve
their checked cash/share deltas, buy costs and presence of sells per instrument
in bounded aggregate state. Retain the greatest archived anchor as a balance-cut
floor. Retirement may not advance beyond any instrument's current balance sample.
Missing balance samples defer retirement. Preserve exact later cash/share debits
for every retained pending/completed/shared authorization block below that floor.
There are at most three such contexts per instrument, hence at most 768 debt cuts.
Rebuild this bounded set from current contexts on each retirement; a new context
at or above the floor starts with zero archived later debt. A pending older
context is retained until its completion is accepted or superseded.

Old shared allowances must not pin the execution map at capacity: fresh balance
reads can still permit retirement while those restrictions retain their original
post-block debits. Missing older cut provenance holds permission. Current
qualified budgets and policy positions remain identical across retirement;
these are explicit test oracles. A regression first demonstrated that bounding
retirement by old shared allowances would prevent it despite fresh balances.

Balance reads below the floor, or at its height with a different hash, have no
qualified expected balance. They hold placement until a fresh supported cut is
obtained. No archived debit is silently omitted from a spendable-funds check.
At and above the floor, initialize the old balance fold with the aggregate and
then apply resident rows using the existing height/anchor rules. Historical
receipt identity and exact anchors remain individually retrievable from verified
capsules; the floor grants no permission to rewrite a finalized anchor.

For any subsequent execution input, consult verified historical membership
before treating a missing resident key as new. Reattach at most one terminal row
and its anchor while processing that exact input. This is an internal overlay,
not an extra resident-capacity allowance for new executions. Restore the old
terminal state without booking money. Run the existing receipt verification,
settlement algebra, risk projection and journal transaction, then detach the
unchanged terminal row and anchor before returning. Exact duplicates, changed
economic terms, changed finalized anchors and conflicting finality therefore
use the same checks as resident executions. Nesting may borrow the same overlay;
another key, retirement or an account snapshot while attached is refused.

The pure ledger does not authenticate disk history. Its narrow terminal
retire/attach/detach API requires an owner that proves historical membership and
that the aggregate money already includes the row. The engine supplies that
proof; unit tests of the ledger alone cannot establish durable deduplication.
No receipt, signature or cached capsule authorizes a POST.

## Bounds and alternatives

Reuse the existing store's namespace, owner revision, exact hash validation,
4 MiB value/shard bounds and bounded value cache, using a distinct execution-key
domain. One retirement adds one immutable capsule/index key. Owner working state
holds only counts/digests plus one optional overlay. No unbounded in-memory
tombstone set, new store framework, worker, lock, unsafe code or dependency.
The existing finite store/disk bounds fail closed; no identity is silently evicted.

Simply deleting ledger rows would rebook duplicate receipts. Waiting for market
redemption would leave a busy unresolved market at the 4,096-fill limit. A second
deduplication settlement implementation would risk diverging economic semantics;
the temporary terminal overlay reuses the canonical one instead.

## Acceptance

Check pure-ledger money/revision preservation, all terminal retry transitions,
changed terms/instrument, provisional rejection, attachment misuse and capacity.
Exercise the authenticated owner with real receipt verification beyond 4,096
lifetime executions, preserving explicit money/fee/inventory oracles. Retry old
receipts across restart and resimulation; reject changed anchors/terms and verify
cache corruption, commit interruption, old-reader refusal and legacy parity.
Then exercise retirement through the continuous service scheduler, separately
from deterministic owner tests, in Debug and Release. Do not claim that an owner
test establishes the continuous-service capacity result.

R12: ledger overlay, historical identity/anchor storage and owner dispatch are
one transaction boundary. Core contracts and tests can be reviewed separately,
but the feature is enabled only with durable owner lookup on every execution path.

Local Debug and Release service acceptance now passes for 4,128 lifetime verified
receipts, including interrupted settlement, archived receipt retries and exact
offline replay. The resident limit and 60-second recovery deadline are unchanged.
See [acceptance and its limits](evidence/recovery-history-pages/README.md).
