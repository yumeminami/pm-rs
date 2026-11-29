# Release strategy cost only after verified conversion

Pre-implementation design, 2026-11-29, base `12774e9`.

The authenticated strategy adds every non-reversed buy's collateral and fee to
market/global cost, including terminal executions in history. A complete Router
conversion sets inventory to zero and credits verified cash but leaves this risk
projection unchanged. Repeated windows can exhaust a cost ceiling even after
all capital is returned. Gross lifetime turnover must remain in the accounting
history, while current risk cost can be released for closed holdings.

Add an explicit automation input for one converted instrument's cost release.
Bind instrument, verified conversion transaction, and exact acquisition cost.
Require the actual portfolio's converted marker and an already verified matching
redemption. Public resolution, an exported request, a reported transaction hash,
an empty balance, or an order cancellation is insufficient. Release each
instrument once; partial conversion of the two-leg market releases only that leg.
Use the same cost calculation over resident and retired executions. The portfolio
already refuses new executions/placements on a converted instrument; a release
must not weaken that closure or any financial reconciliation gate.

Store the bounded released entries in automation state and subtract their exact
amounts from strategy cost. Retain cash, inventory, fees, fills, reservations and
redemption facts unchanged. Keep absent releases omitted from state/INFO bytes.
Old journals retain their historical decisions and exact resimulation until a
new explicit release event occurs; old readers reject that event. Do not silently
change old cost semantics during loading or pretend redemption was the same as
a zero-cost purchase.

The serial running owner records at most one ready release per dispatch turn,
before the next policy clock input. Use the existing plan/append/commit/publish
transaction and fault hooks; replay does not autonomously discover releases.
Restart catches a verified conversion committed before its release. Repeating
the scheduler emits no duplicate event. No new worker, network request, unsafe
code, float, ledger reset, or risk-limit increase is necessary.

Acceptance: show an actual policy quote blocked by the old cost ceiling becomes
eligible after verified conversion/release, with cash authorization gates still
binding; partial leg release; zero payout/loss; historical execution retirement;
unverified/forged/duplicate rejection; exact normal replay and policy resimulation;
old prefix compatibility and old-reader rejection after release; real SIGKILL
before and after durable release; running service conversion to next-window
signature under a tight cost ceiling. Keep the previous maker sizes and SDK
signature verification. Market/instrument retirement and taker integration remain
separate unfinished work.

## Running behavior

No operator reset or risk-limit increase is needed. After a conversion is booked,
the automatic service and `auto-dispatch-clob` path append one eligible
`release_cost` input per dispatch, before the next policy clock. While the owner
is paused, released policy room remains available for a later explicit resume.
Fresh balances, authorization, financial discovery, market/feed/clock readiness
and normal placement controls still govern any subsequent order.

INFO gains `automation.released_strategy_costs` only after the first release.
Each entry contains the instrument bytes, verified transaction and original
`cost_micros` (gross buy collateral plus fee). It represents risk room returned,
not cash received or realized profit. A zero payout can release a fully converted
leg's cost while the cash loss remains. Partial conversion leaves the other leg's
cost and inventory in place. Historical turnover and receipt identities remain
available to reconciliation and replay.

An interruption after conversion but before release leaves conservative old risk
usage until the next dispatch. An interruption after release commit recovers the
same entry; the scheduler will not release it twice. The offline reader does not
invent release events. Historical journals keep their old decisions until an
explicit recorded release, and older binaries refuse that new input.

The release list shares the existing 256-instrument bound. It does not implement
authenticated market retirement, unlimited uptime or journal/recovery compaction.
No throughput or latency improvement is claimed. See the
[local validation record](evidence/automation-cost/README.md) for compatibility,
crash, tight-budget next-window service acceptance and remaining limits.
