# One managed order across execution adapters

Design base `5fb4bbb`, 2026-11-29. Plan section 2 requires the same strategy,
OMS, risk and ledger in paper and live execution. The existing paths share
submission instructions, canonical executions and per-order risk, but keep an
authenticated OMS state and independently mutable paper phases. Each adapter
also closes risk itself. Replace these authoritative order states with one
`pm-oms::Order` used by the authenticated, manual paper and paired paper owners.

## Contract

The common order owns the existing OMS state and `pm-risk::OrderRisk`, privately.
Only normalized order observations, lifecycle events and canonical execution
changes can mutate it. A transition and its financial consequences are computed
on a copy before publication. Invalid state changes or decreasing quantities
leave both state and risk unchanged. Terminal state closes the order's reserve
but cannot clear missing execution evidence or reversal reconciliation debt.
Definitive order evidence is required to clear that debt; a timeout is not such
evidence. Execution reversal is handled by the same order object, including the
existing Matched-to-Canceled transition and financial reconciliation fence.
Quantities in order events/observations are cumulative matched shares. Individual
execution deltas remain ledger facts and cannot imply order terminality by themselves.

Preparation creates Unknown with fresh, unconsumed risk. It is an in-memory
model, not a send permit: the existing journal owner must commit before exposing
it or dispatching a request. Paper plans remain discardable copies; no simulated
fact authorizes a network send. The existing live typed journal permits and
signature/request checks remain mandatory.

Keep the current authenticated state transition semantics. Add an explicit
Rejected state for refusal before acceptance, so paper local-policy/post-only
refusals do not need an independent phase flag. A final simulated cancel is a
definitive observation. The matcher remains an execution adapter with its own
venue book, matching quantities and delivery timing; its reported order state
and fills feed the common order. Pending simulated delivery/cancel deadlines,
fee-model bases, queue position and transport receipts are adapter facts.

Paper phase labels become read-only projections of the common state. Paired
remaining shares come from original quantity and canonical gross executions,
not a second mutable progress counter. Keep old JSON field order, values and
durable decisions for existing histories. The matcher and strategy algorithms,
fee rounding, journal versions and live qualification requirements do not change.

## Scope and verification

`pm-oms` gains normal dependencies on the existing pure risk and ledger crates;
there is no external dependency, I/O, allocation in order transitions, unsafe
code, clock read or background task. State remains fixed-size per resident
order. This is a concrete common owner used by all current paths, not a fourth
service or a helper left alongside the old mutable state.

Unknown still means that the prepared request's outcome is not known. The
`waiting()` projection is used by simulated delivery scheduling; it must never
be interpreted as permission to retransmit a live request. Existing live journal
state strings are validated at the schema boundary before normalization. New
Rejected observations do not widen that historical schema. Paired remaining
quantity uses gross fills, so reversal cannot silently create a new tradable
remainder after an order has ended.

Test atomicity, every supported transition's state/risk coupling, cancellation
with missing receipts, reversal of filled orders, repeated observations and
rejection. Run the actual adapters and old/new process continuations, including
paper state hashes, Decimal amount oracles, crash recovery and retired orders.
Verify source consumers cannot mutate financial terminality independently.

This step does not complete the full OMS specification: evidence-gated revival
and quarantine rules still need implementation and qualification. The shared
automatic account owner, multi-instrument live authorization, automatic durable
sends, real fill calibration, sustained operation, Linux and planned release
artifacts remain required for the full objective.

## Reproduction

The [validation manifest](evidence/shared-order/validation.json) records the
source patch and executable hashes, commands, raw reports and explicit remaining
gaps. The existing execution, V3, manual-paper, paired and streaming process
fixtures compare retained `5fb4bbb` executables with this implementation. The
fixtures are unchanged; both old/new writer directions and old-reader recovery
remain required. No real credentials, production endpoints or orders are used.

Before generated evidence, R12 counts 141 net production lines and 282 test
lines. Its final production category also includes the machine-readable process
reports and manifest. Keeping this change together removes all three independent
order-state owners in the same commit; the larger evidence files do not enter
the runtime or dependency graph.
