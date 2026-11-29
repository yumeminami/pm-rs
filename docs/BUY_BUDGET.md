# Explicit collateral budgets (design before implementation, 2026-11-28)

## Behavioral contract

ExchangeV3 FAK/FOK BUY targets cash, while GET order `original_size` and
`size_matched` are shares. An improved execution can buy more shares than the
signed minimum. That is not a cash-budget overfill. GTD BUY and all SELL orders
keep share targets; historical CTF orders retain their existing interpretation.

Sources: [API migration](https://docs.polymarket.com/migrate/polymarket-v2/api-integrations.md),
[GET order schema](https://docs.polymarket.com/api-reference/trade/get-single-order-by-id.md),
and unmodified `polymarket-client==0.20.1` protected market-order preparation.
These specify interfaces; loopback evidence cannot establish live acceptance.

New input uses `buy_budget: {"version":1, "cash":"2.20", "tick":"0.01"}` instead of `size`.
Cash excludes fees. The separately explicit `cash_fee_cap` is reserved in
addition. Cash must be positive whole cents; reject rather than silently round
user money. The tick is persisted and must equal the admitted market/account
tick. No inference of units from order kind, side, or a historical `size` field.
Only explicitly budgeted ExchangeV3 FAK/FOK BUY is newly admitted.

## Mechanism and compatibility

* Give pure Intent an explicit Shares/BuyBudget amount. Replace the ambiguous
  size getter with `signed_shares`: a target for share orders, a minimum for
  budget orders. A validated budget stores cash, tick, and the signed minimum.
* Match SDK floor rounding of the minimum shares: precision 3/4/5/6 decimals
  for ticks 0.1/0.01/0.001/0.0001. Reject zero, overflow, and encoded prices at
  or above the next 0.0001 ask. Integer i128 intermediates only. Keep the existing
  conservative minimum-share policy but allow fractional signed minimum shares.
* Risk, journal envelope checking, signing and venue validation all derive amounts
  from the typed Intent. Venue receives the explicit budget independently of
  unsigned orderType; a GTD-to-FAK envelope edit alone remains insufficient.
* Introduce budget schema version 1 and an optional gross-cash execution counter.
  Require the version on new budget inputs; reject unknown versions. Omit both
  on legacy orders, preserving old serialized decisions, hashes and replay.
  Existing readers reject the new input field through deny_unknown_fields;
  no legacy record is silently reinterpreted. Account formats 4/5 remain unchanged.
  Preserve serialization of empty legacy `size` too, including invalid inputs
  bound into historical policy checks. Budget inputs canonically store empty size.
* Continue to record observed/matched/gross/net progress in microshares. Budget
  progress has no share-target ceiling. Only a terminal status ends the budget
  order; equality with the signed minimum does not prove completion. An
  authenticated MATCHED response requires positive matched shares. A cancellation
  may have zero shares. Ambiguous/absent/malformed replies retain cash.
* Count actual gross collateral once per execution identity, separately from
  fees and shares. Price protection uses the signed cash/minimum ratio with a
  one-micro rounding allowance; the total gross cash must still fit the budget.
  Actual receipts are booked even when an overspend or fee breach raises alarm.
* While active, retain budget minus booked gross cash, plus remaining fee cap.
  A terminal order with missing share executions or incomplete discovery retains
  the remaining cash budget. Release the unspent remainder only when terminal
  progress is covered by booked executions and discovery is complete. Reversal
  requires reconciliation and restores the full budget hold until definitive
  order evidence resolves the ambiguity. No share-to-cash estimate frees funds.

The single journal writer retains ownership; no new threads, unsafe code,
dependencies or transport paths. Arithmetic is bounded, allocation-free core
work. Existing HTTP limits, fsync-before-send, recovery without signing/reposting,
two-provider receipts and nonloopback placement prohibition remain in force.

## Alternatives and hostile inputs

Changing the meaning of `size` would corrupt replay and permit unit confusion.
Deriving spend from limit price times matched shares would report false overfills
and could free incorrect cash. A new explicit discriminator avoids both. The
extra input tick makes SDK rounding reproducible; stale/mismatched ticks fail
before signing. Reject mixed size/budget, SELL/GTD budgets, CTF budgets, malformed
cash, unsupported ticks, swapped envelope amounts and missing budget proof.

GET cannot prove cash spent, and an empty trade page cannot prove no fills.
Keep existing absence conservatism. Preserve monotonic gross consumption across
reversals; reconciliation is needed before risk release. Late receipts remain
money evidence and must not be discarded because local status is terminal.

## Validation

Independent SDK preparation vectors across supported ticks, amounts and rounding
edges; pure boundary/overflow tests; journal/venue binding negatives; improved
price and partial/canceled/no-fill progress; actual cash/fee overspend, duplicate
and reversed executions; missing-receipt/discovery holds; keyless process replay
and crash boundaries with an independent HTTP peer. Run repository checks and
relevant release validation, record exact skips and environmental limits.

## Implemented evidence

The [automatic strategy integration](AUTOMATION_BUDGET_TAKER.md) now uses this
primitive under an explicit cash-risk profile; its
[acceptance record](evidence/automation-budget-taker/README.md) includes continuous
service, independent SDK signing and crash recovery.

The explicit input, typed reservation/signing, independent venue validation,
gross-cash accounting, share progress, conservative release and compatible
replay are implemented. [Recorded validation](evidence/budget/README.md) covers
SDK equality, nine default-release flows and two actual process-kill recoveries.
Production placement remains disabled. This is not live protocol qualification
or completion of the continuous trading service.
