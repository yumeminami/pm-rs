# Automatic V3 cash-budget taker

## Contract and decision (2026-11-29)

Connect the existing ordered strategy loop to the existing authenticated BUY
budget execution account. No second order owner, ledger or sending path. The
legacy policy and profiles remain unchanged when the extension is absent.

An optional `v3_budget_taker` in the effective parameter document explicitly
selects version 1, `share_limits: "nominal_targets"`, BTC and ETH per-order gross
cash ceilings (zero disables that symbol), and a fee-rate bound in parts per
trillion. This is an account-wide acknowledgement: base quantity and market/
global net-share settings are sizing targets, **not maximum received shares**.
Price improvement can exceed them. Actual inventory still governs subsequent
decisions. Hard spend controls are the signed gross cash budget, separately
reserved fees, wallet authorization, and market/global outstanding cost limits.
External fee violations are booked and alarmed, never discarded to satisfy a
local ceiling. This extension does not grant production/live qualification.

The fee bound must be at least each enabled symbol's configured policy fee rate.
For `fee = shares * rate * p * (1-p)` and `cash = shares * p`, fees are at most
`cash * rate`. Reserve its ceiling plus the existing 8,192-micro rounding cushion,
not a limit-price fee per nominal share. The bound is an explicit operator
assumption, not a claim that market metadata attests a fee schedule. Price and
gross cash remain enforced by the signed order and existing receipt accounting.

Derived cash is floored to whole cents. Proposal construction clips nominal
quantity to available cash including the fee bound and per-order cash ceiling;
below-minimum signed shares or inadequate displayed cash depth produce a held
decision, not an owner error. Pending reservations remain unsigned. A qualified
pending take is consumed and a fresh FOK input is built at the same original
limit; its input records gross cash, tick and fee cap. Sent/ambiguous FOK holds
block another take on that leg until definitive zero-fill completion. Subsequent
actual fills, including shares above target, use the existing execution ledger.

Continuous-service acceptance exposed a clock/book phase lock: the reference
policy consumes a pending take at 250 ms even if the newest depth still predates
that deadline. A 300-ms book stream can then produce only repeated `FokFailed`
decisions. For the explicit budget profile only, a valid-valued pending take
waits with its existing unsigned hold until post-latency depth arrives. Quote
expiry, input gaps and invalid valuation still abandon it; stale depth never
qualifies a send. Keep the shared fixed-share reference policy unchanged.

## Persistence and trust boundaries

Selection uses the existing paused, drained, authenticated `auto-configure`
transaction, expected hash and session check. Reject it for non-V3 authenticated
accounts. The [paired adapter](PAIRED_BUDGET_TAKER.md) accepts the same document for
unsigned simulation through its existing matcher. Absent extension is omitted on serialization, preserving
old document hashes, decisions and replay. Old strict readers reject new profiles.
The per-lane limit is deterministic from the recorded document. No I/O, clock
reads, threads or new unbounded collections are introduced in policy evaluation.
Untrusted depth cannot create a fill; send/reconcile/receipts retain their
existing authenticated boundaries. Restart consumes committed events; it does
not send a prepared request again or infer execution from a share target.

Review found that resident order retirement otherwise forgets a completed take.
Retain a set of taken budget instruments (bounded by the 256-instrument registry,
omitted while empty). Derive it from committed order retirement and from late
execution updates when an archived order's immutable strategy context is restored.
Resident orders still use their actual executions/holds. The set is monotone for
each registered instrument, including reversed fills, and does not consume a
take for a definitive zero-fill order. It is not cleared by pause or parameter
changes. Future instrument retirement must retire this set with that registry.
The existing retirement/receipt records contain all inputs to reconstruct it;
no extra non-durable cache or external lookup becomes strategy truth.

## Alternatives and acceptance

Removing the V3 guard alone was rejected: a cash BUY cannot enforce a finite
hard received-share cap from its signed limit. Inventing a minimum fill price
or silently converting share caps was rejected. Retaining the opt-in guard is
appropriate for profiles that still require hard share ceilings.

Acceptance: legacy byte compatibility; strict configuration and no partial
publication; BTC/ETH selection; fee/funding/cents/minimum/depth boundaries;
actual pending-to-signed FOK with independent pinned SDK verification; improved
price fills above target, pending/reversed/duplicate accounting, real overspend
and fee alarms; replay/resimulation and real SIGKILL boundaries; existing feature
checks in Debug and Release. Loopback execution is not evidence of FVM returns.

Protocol references checked 2026-11-29:
[V3 cash target](https://docs.polymarket.com/migrate/polymarket-v2/api-integrations.md),
[fee formula](https://docs.polymarket.com/trading/fees.md).

## Operator selection

Read `pm-ctl auto-parameters SOCKET`, edit its complete `document`, and publish
through the existing [paused parameter update](AUTOMATION_PARAMETERS.md). Example
extension (cash micros, rates in parts per trillion):

```json
"v3_budget_taker": {
  "version": 1,
  "share_limits": "nominal_targets",
  "btc_cash_cap_micros": 0,
  "eth_cash_cap_micros": 1000000,
  "fee_rate_bound_ppt": 100000000000
}
```

These are illustrative limits, not calibrated trading settings. Zero disables
one symbol; both zero is rejected. Every nonzero cash cap must be whole cents.
Per-symbol maker/taker edge and fee settings remain in `profiles`; enabling the
extension alone does not manufacture an edge or bypass fresh-book, financial,
clock, market-window or venue-minimum checks. The fee bound is separate from the
expected fee used by the strategy. An account-wide share-target acknowledgement
is required even if only one symbol enables budget orders.

`scripts/ci_auto.sh` runs the budget promotion SIGKILL matrix and continuous
service/SDK acceptance in both build profiles. The service uses synthetic public
keys and local peers; it does not broadcast or connect to a trading venue.
