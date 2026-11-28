# One per-order risk owner

Design base `30d354e`, 2026-11-29. Plan section 2 still requires one strategy,
OMS, risk and ledger with only the bottom execution adapter changing. The shared
ledger is in place; authenticated, manual paper and paired paper still keep
independent execution counters and reservation calculations. Remove that
financial ownership duplication from the existing paths rather than adding a
fourth account or an unused risk helper.

## Contract and ownership

Introduce `pm-risk::OrderRisk`, with immutable intent/limits and private matched
progress, execution totals, terminal and reconciliation state. It owns the
financial progress of an order. Existing transport/matcher status remains in
the adapters and supplies explicit terminal or reconciliation observations.
This is not yet a common transport order FSM or automatic live service.

Two explicit limit contracts are needed: intent quantity or collateral budget
plus fee caps, and an all-in cash ceiling. The latter covers the simulator's
existing per-fill rounding and modeled fees. These are order inputs, not a
paper/live mode switch. Identical inputs and observations must give identical
risk, whichever adapter supplies them. Fees and matching remain adapter facts;
the risk owner neither invents fills nor refunds execution money.

The common ledger supplies the canonical transition, bound to order, instrument
and immutable execution terms. Gross progress and fee totals advance only on a
new execution; reversal changes net progress once and requires reconciliation.
A repeat or ignored late notification does not consume a reservation twice.
Each committed ledger observation has a checked increasing revision. The risk
owner remembers its last execution revision, so reusing a copied transition is
an error rather than a second consumption of funds. A fresh duplicate notice
gets a new revision with unchanged canonical progress and remains a no-op.
Revisions are reconstructed internal state, not new journal fields or send tokens.
Pure preflight runs against current risk state; live commit recomputes and
checks the recorded decision before publishing. Paper continues planning on a
discardable clone. Neither a projection nor a simulated fact grants send authority.

Quantity holds retain unknown matches, unfinished discovery and reconciliation
debt. Budget holds retain unspent gross budget and fee allowance until the order
is terminal and all evidence is accounted for. Cash-ceiling holds retain their
unspent amount while open. Explicit simulated cancellation provides final order
knowledge and releases its remainder; a live cancel timeout never does.
Verified overfills and deficits remain ledger truth and inhibit further risk.

## Compatibility and boundaries

Remove the live in-object execution counters and the paper cash-cap/spent/share/
fee fields as independent mutable financial state. Existing serialized output
and decision schemas are projections of the common owner. Keep format-1's
historical reservation path explicit. Retired paired orders are already proven
inactive; late finality for their retained executions must not recreate a risk
owner or a reservation.

Preserve old journal decisions, including optional gross-cash fields, fee-cap
accounting, first-seen reversal, discovery cursor holds and overflow faults.
Quantity orders historically do not aggregate gross cash for risk; their
quantity/fee counters remain the bound. Modeled fee bases still belong to the
simulator because cumulative fee rounding is part of its execution model.

`pm-risk` may depend on the pure `pm-ledger` transition type; neither core adds
I/O, time, serialization, threads, unsafe code or external dependencies. Risk
state is fixed-size per resident order. Its accounting methods allocate nothing.
The existing account/order capacities and durable history boundaries remain.

## Verification and remaining work

Use independent amount tests for partial match without execution, provisional
credit, reversal before/after observation, duplicate/late facts, fee and ceiling
exhaustion, discovery pagination, terminal holds and arithmetic failure. Verify
wrong order/instrument/side cannot affect risk. Run old/new real-process journal
continuations, authenticated receipts and keyless recovery, both paper models,
paired state hashes and retirement/archive checks.

The complete destination still needs a common order lifecycle/automatic owner,
multi-instrument live qualification, durable automatic sends, real fill
calibration, sustained operation, Linux and the planned release artifacts.
This migration must be used by all three current owners before it counts as
progress; retaining duplicate authoritative financial fields is not acceptable.

## Reproduction

The [evidence manifest](evidence/shared-risk/validation.json) records the base
commit, patch and binary hashes, exact commands and results. The existing
`smoke_execution_compat.py` runs both writer directions against a retained
`30d354e` executable. `smoke_v3.py` checks signed requests, receipts and account
qualification; `smoke_paper.py`, `smoke_paired.py` and
`smoke_paired_stream.py` check the current adapters against their independent
amount expectations and prior executable. Their readers must not change the
journal. No new compatibility oracle was added for this migration.

Core tests exercise the new ownership boundary directly, including rejection of
a reused projection before mutation. Workspace CI, all-feature engine tests and
release core/paper tests cover integration. Before generated evidence, R12
reports 364 net production lines and 381 test lines; most new production code
is the fixed-size risk owner and the old serialized field projections. The
final R12 production category also counts 2,790 lines of evidence JSON, raising
its net total to 3,154 and triggering the advisory size warning. Those files
contain the reproducible process results and manifest, not runtime logic. One
commit keeps all three existing owners on the same financial contract. The
removed financial implementations do not remain as alternate runtime paths,
except the explicit format-1 history.
