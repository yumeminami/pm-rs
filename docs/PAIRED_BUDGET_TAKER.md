# Paired strategy cash-budget execution

Design before implementation, base `ae94a8a`, 2026-11-29.

## Contract

The paired strategy owner must accept the same explicit `v3_budget_taker`
parameter document as the authenticated owner. BTC/ETH cash ceilings, fee bound,
nominal share targets, funding, post-latency depth and ordered Up/Down policy
evaluation keep their existing meanings. A zero cash ceiling disables that
symbol's taker under this profile. Maker orders remain share orders. Waiting
takes reserve money without entering the matcher; only the promoted FOK executes.
Actual improved-price shares, gross collateral and per-price fees enter the same
shared ledger. Proposals and nominal share targets are never fills.

Use the existing `Intent::buy_budget`, cash-ceiling risk owner and pure matcher.
The matcher already consumes gross cash across shadow depth and atomically rejects
insufficient FOK liquidity without partial depletion. This slice connects the
paired adapter to those primitives; it introduces no second matching engine.

## Ownership and persistence

The serial paired owner plans on a cloned state and publishes only after journal
commit. Parameter publication remains paused/drained with an expected fingerprint.
The effective document supplies the budget limits when each order is created.
The immutable typed intent and all-in ceiling stay in its existing order core;
later parameter revisions cannot reinterpret an old terminal order. The summary
adds budget diagnostics only for such intents. `spec.qty_micros` and `remaining`
continue to describe nominal share targets; actual budget progress is explicit.

Fees use each actual fill price and the recorded symbol's modeled fee rate.
Reserve the shared planner's ceiling of gross cash times the fee-rate bound plus
the existing 8,192-micro rounding cushion. The rate assumption is already checked
against every enabled symbol's configured fee. Actual positions and cash holds
continue to govern subsequent policy decisions. A filled or reversed take remains
taken under the existing venue state; pause, order retirement and configuration
updates do not clear it. Finality and market payout retain their current ledger
and historical-identity paths.

No execution-record version change is needed: the explicit budget extension in
the recorded parameter event is the discriminator. Pre-extension paired readers
parse that document but reject it at their existing configuration boundary.
Acceptance compares this against frozen binaries. Without the extension, no extra summary
fields, altered decisions or changed hashes may appear. Keep the old fixed-share
path available for exact legacy replay. Do not infer budget semantics from FOK
alone or silently change the meaning of a historical share amount.

Only the owner calls the matcher. Public depth may cause a simulated fill under
the selected counterfactual model; it grants no signing or live-send authority.
Malformed budget documents, disabled-symbol forged operations, stale clocks/depth,
insufficient liquidity and funding errors must fail without partially publishing
money. The existing bounded books, order/execution caps, checked integer math,
cloned transaction boundary and journal limits remain; no new thread, unsafe code,
dependency, network source or unbounded state is introduced.

## Acceptance and limits

Check cash/fee/minimum/cents boundaries; BTC/ETH selection and maker preservation;
pending holds across latency; improved-price shares above target; shared funding;
full-budget depth and FOK rollback; final, reversed and duplicate executions;
parameter changes with old terminal orders; order/market retirement; exact normal
replay and policy resimulation. A real process SIGKILL before/after publication
must preserve the correct side of the commit and retry identity. Compare legacy
prefixes against frozen readers and require their refusal of the new profile.
Run targeted and relevant full suites in Debug/Release and promised feature checks.

These checks qualify the adapter and arithmetic, not the matching model's realism.
Recorded real-input comparisons, independent fill calibration, new forward data,
Linux/sustained operation and FVM behavioral replication remain separate work.

## Operator selection and interpretation

Read and edit the complete document through [paired parameter commands](PAIRED_PARAMETERS.md).
Publish while paused and drained, using its current expected fingerprint. Streaming
accounts require the current local control session; offline configuration cannot
bypass that boundary. The same extension as the authenticated adapter is accepted:

```json
"v3_budget_taker": {
  "version": 1,
  "share_limits": "nominal_targets",
  "btc_cash_cap_micros": 400000,
  "eth_cash_cap_micros": 0,
  "fee_rate_bound_ppt": 100000000000
}
```

These amounts illustrate the contract, not calibrated settings. All enabled
symbol policy fee rates must fit the bound; both cash caps cannot be zero. The
budget is floored to cents from the original limit and nominal shares. At a 0.20
limit and two-share target, gross cash is 0.40 and the all-in hold is 0.448192 at
the illustrated bound. If the next eligible ask is 0.10, the full-budget matcher
buys four shares, with a modeled 0.036 fee at rate 0.10. Three available shares
at 0.10 cannot fill the 0.40 budget even though they exceed the nominal target.

INFO preserves `spec.qty_micros` and `remaining` as nominal-share diagnostics.
Only budget orders additionally expose `budget`: `cash_micros`, protected
`minimum_shares_micros`, `tick_pips`, non-reversed `actual_shares_micros`,
`gross_spent_micros` and `cash_fees_micros`. `cash_cap` includes the fee allowance;
`spent` includes actual cash and fees. A terminal or reversed order may retain a
nominal remainder; inspect `phase` and budget progress instead of treating that
remainder as spendable cash or an executable order. Existing historical execution
queries retain actual quantities and amounts after resident order/market retirement.

The old fixed-share path remains the Python component-comparison baseline.
Selecting budgets deliberately changes share amounts, cash-depth eligibility and
pending-depth waiting. It is not a new claim of byte-identical Python policy output
or evidence of FVM's private order behavior.

Reproduce with `scripts/ci_paired.sh` and `scripts/ci_paired_stream.sh`. For the
compatibility boundary, pass a frozen `ae94a8a` paired-paper binary to
`scripts/smoke_paired_budget.py --legacy-binary PATH`. For commit-boundary SIGKILLs,
build with `paired-paper,fault-injection` and add `--crash`. The stream scenario
uses `scripts/smoke_paired_stream.py --budget` and optional `--crash`; all peers
are loopback synthetic sources. [Recorded evidence](evidence/paired-budget-taker/README.md)
states the tested profiles and remaining qualification work.
