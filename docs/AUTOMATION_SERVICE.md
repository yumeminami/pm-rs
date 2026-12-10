# Continuous authenticated strategy service

Design base `d5128ff`, 2026-11-29. The next observable result is `serve`
consuming the real reference and public-book protocols, running the shared
strategy on its authenticated account, and dispatching through the existing
durable signing and accounting path. No second balance, matcher or sender.

The serial engine remains the sole journal/account owner. Existing bounded
reference/book workers own their sockets and publish data only. Persist source
bindings, generation/link changes and sanitized deliveries in automation
transactions; retain the existing tracker validation and snapshot barriers.
Disconnects, invalid sequences, stale queued data and changed ticks fence the
affected proposals and request cancellation. Public trades never book money.
Replay applies committed facts and operations without credentials or network.

Startup first commits the normal paused runtime session and automation restart,
abandons unsigned work, clears historical inputs and queries sent orders one
at a time. Resume remains an explicit control command, after this startup scan.
Source coverage and the existing qualification gates must still be satisfied.
Pause/cancel-all synchronize the strategy flag; sent funds remain reserved until
exchange/execution evidence releases them. Shutdown records the same pause;
unconfirmed cancellations remain durable work for the next session.

Each owner iteration processes bounded deliveries, services control and performs
at most one automatic placement/cancellation. Reader link generations are checked
again immediately before durable Prepared, after any blocking qualification or
signing. Known pre-Prepared readiness failures hold dispatch; journal failures
stop the service. Existing synchronous authenticated calls can delay control
until their bounded timeout; this change does not claim a latency guarantee.

Static enrolled portfolios remain supported. [Automatic rollover](AUTOMATION_CYCLE.md)
adds discovery and qualification in the same account. Order/execution history,
effective parameter updates and optional closed-market retirement reuse that owner.
Full revival/quarantine, deployment, execution calibration, sustained operation and
Linux remain in the full goal.
V3 automatic budget FOK stays held under the existing share-limit profile.
The explicit [cash-budget profile](AUTOMATION_BUDGET_TAKER.md) enables it through
the same owner with nominal share targets and separately reserved fees.

Verification uses loopback WebSocket peers, independently checked signed CLOB
requests and existing receipt accounting. Exercise startup pause, both outcome
orders, stream loss/reconnect, operator pause/resume, restart without resending,
offline replay and old recorded-input compatibility. No production order or
credential is needed for this integration.

## Configuration and operation

Build with `--features auto-strategy`, initialize/qualify a format-6 portfolio
and enroll it with `auto-bind` as described in `STRATEGY_DISPATCH.md`. Add this
field to the normal `serve DIR SERVICE.json` configuration (paths are relative
to the service file). Authenticated transport and continuous maintenance are
required. Do not also configure the independent observation-only `book_feed`.

```json
{
  "strategy_sources": {
    "version": 1,
    "credentials_file": "reference-private.json",
    "reference": {
      "version": 1,
      "endpoint": "wss://ws-live-v2.polymarket.com/ws",
      "symbols": ["btcusd"]
    },
    "markets": [{
      "market": 1,
      "source": {
        "version": 1,
        "endpoint": "wss://ws-subscriptions-clob.polymarket.com/ws/market",
        "condition_id": "0x<the enrolled market condition>"
      }
    }]
  }
}
```

The source configuration must cover every enrolled market exactly once; both
tokens are taken from the enrolled strategy. Subsequent starts keep the same
source fingerprints and token/condition mappings. Reference credentials use the
existing private-file contract (regular file, same owner, no group/other access,
at most 4 KiB), and are never included in the journal. Existing endpoint/proxy
validation applies; the example does not enable production placement.

The BTC5 trial can set `"shared_btc5_books": true` in `strategy_sources`.
This starts one public WebSocket for the Up and Down tokens of each discovered
window. Book and reference checks still apply to both sides. A reconnect fences
both books until the new generation restores depth. The reader for a prewarmed
window survives rollover as long as both token bindings are unchanged.

The option defaults to `false`. The shared reader records one `market_pair`
event per public delivery so replay applies the same frame to both books.
Use a build that supports `market_pair` to reopen a journal after shared mode
has written to it. To return to separate readers on that journal, keep this
build and set `shared_btc5_books` to `false` before a paused restart.

An experimental BTC5 cycle can also set `hedge_stability_depth_multiple` to
`4` or `8` in `cycle.dual_mm_btc5`. It requires the best ask to stay at or below
the computed hedge limit for the preceding 500 ms with executable depth of at
least the selected multiple of the hedge shares. Missing depth, a source gap,
or an insufficient observation interval holds a profitable hedge. The existing
defensive hedge path keeps its original criteria. The field is omitted by
default and the BTC5 startup generator leaves it unset. The option is part of
the immutable cycle policy.

The ordinary `pm-ctl info/resume/pause/cancel-all/shutdown` controls apply.
Manual `place` and single-order `cancel` receive explicit errors for a managed
strategy. INFO distinguishes current reader links from recorded source state,
shows startup queries remaining and dispatch holds. Startup queries are bounded
to one order per polling interval; inconclusive evidence continues to hold risk.
Cancel-all uses the existing poll job; ordinary pause/source cancellation uses
the automatic dispatcher. Shutdown does not wait for exchange cancellation;
use cancel-all and inspect its completion when that is the intended operation.

Known pre-Prepared source changes hold dispatch; invariant, journal and other
unhandled I/O failures terminate the service and require a paused restart.
Continuous reference/book readers are not an exchange clock qualification.
Local UTC is checked against a persistent monotonic anchor; source generations
are checked again after clock/metadata/signing work and before Prepared.

The read worker and shared execution account book finalized receipts; public
trade messages and DELETE acknowledgements cannot release or create money.
The authenticated resident order limit remains 512; reaching it holds proposals.
For automatic cycles, set `market_retirement: true` inside `maintenance` to enroll
[closed-market retirement](AUTHENTICATED_MARKET_RETIREMENT.md). This durable opt-in
reclaims resolved, reconciled empty assets and their completed strategy/outbox
state. INFO reports cumulative market history and resident maintenance scope
counts. `auto-market-history DIR MARKET_ID` reads the retained capsule offline;
old order queries and duplicate receipts continue through the historical owner.
Unresolved or unverified obligations still hold the fixed capacity.

R12: this integration exceeds 400 net lines because persisted source validation,
the running owner, source/Prepared race checks and independent protocol fixtures
must be reviewed together. Shared binding/credential code was moved without
changing paper schemas; strategy math, signing and receipt rules are unchanged.
### Bounded BTC5 Dual MM candidate

Set `cycle.btc5_trial_start_s` to a five-minute boundary and provide
`cycle.dual_mm_btc5` with `window_loss_micros`, `cumulative_loss_micros`,
`take_profit_micros`, and the expected `fee_rate_ppm`. Omit `reference` and
`credentials_file` in the strategy feed configuration to use the native Binance
BTCUSDT closed one-second history. CLOB credentials are still supplied through
the existing authenticated account configuration. A missing or different public
market fee schedule holds admission. Omit `defensive_loss_micros` for
profit-only completion. An explicit bound permits a separate loss-reducing
hedge, which does not count as locked profit.

The owner consumes already queued book updates together, with the original
per-feed ordering and no batching timer. Contiguous price changes from the
same connection, market, and venue timestamp are applied together before the
final best prices are checked. Fragment boundaries and original sequence numbers
are retained in the journal. A strictly older delta cannot refresh depth after
a complete snapshot has replaced it. The pilot leaves its order prices on the
cent grid when the venue temporarily uses a finer tenth-cent grid. Opening prices
use two fresh books and the Binance reference. Both Maker legs reserve shared risk together and
reach the CLOB in one `/orders` request, using two signed orders and one
durable preparation commit. Each leg retains its own order hash, liability,
and response. An unknown result keeps that leg funded for lookup by hash.
The two orders can fill separately. [Polymarket batch submission](https://docs.polymarket.com/api-reference/trade/post-multiple-orders)

A share-sized hedge waits for the prior working orders to drain and for the
required fill evidence. It uses the fee-inclusive bound and cannot exceed the
confirmed share deficit. Any GTC remainder enters the cancel and reconciliation
path before another order may use its reserve. The candidate still uses the
existing placement gate in the generic service. The dedicated
`serve-btc5-pilot` entry admits one frozen 12-window production run after the
account, clock, exposure, and CLOB heartbeat checks pass. The
`check-btc5-pilot` entry runs the read-only account startup checks. It exposes
only `info` on its control socket and skips strategy order dispatch. A pass
confirms the fresh pilot journal's initial reconciliation, time and collateral
qualification, and CLOB reads showing opening permission and zero working
orders. `observe-btc5-pilot DIRECTORY CONFIG` uses the same read-only control
and feed paths and stays paused across market windows. Sample `info` during
each window to record both book lanes, reference input, and market-scoped
reconciliation. Verify location eligibility and the previous account journal
separately. A true local clock
fault stops new orders and starts cancellation and reconciliation. Loopback
validation covers the decision, signing, and batch response handling.
Production response time and fill performance require real-window evidence.

### WVM BTC5 execution candidate

The authenticated owner accepts the `wvm-btc5-v1` strategy policy for a bounded
BTC5 cycle. Its Binance and Polymarket feeds use the same ordered batch path as
the BTC5 pilot. It evaluates the shared WVM signal on ledger positions, open
purchase cost and outstanding reservations. The enrolled parameters are frozen.

Maker uses independent post-only GTC orders. The Taker candidate uses a fixed
share limit and caps size by displayed best-ask liquidity. It submits a
marketable GTC and requests cancellation of an outstanding remainder. An
exchange-reported partial match keeps funds reserved until order and execution
evidence arrive. When a GTC lookup reports `MATCHED` below the signed quantity,
the live WVM owner stops sending cancels for that order. A separate reader
rechecks the exact order and the wallet’s open orders. The owner releases the
remaining hold once a complete account page excludes the order and finalized
receipts account for the reported quantity. A definitive `LIVE` lookup returns
the order to normal cancellation. If the CLOB later returns an authenticated
JSON `null`, recovery retains the latest definitive `MATCHED` from the journal.
The closing record binds its sequence to the new account-page and receipt checks.
Paper retains its own modeled arrival time.

The WVM pilot profile accepts `window_count` of 1 or 5–10 and requires `total_cost_micros`,
`window_loss_micros`, and `cumulative_loss_micros`. The frozen BTC5 rules use a
17-share target, 20 shares of net exposure per market, 40 shares across markets,
and a $100 per-market cost cap. During the pilot, the signed-order grid is one
cent. The loss limits assume that working orders may fill independently.

`wvm-btc5-pilot-prepare DIR PROFILE` reads account and market eligibility and
writes the bootstrap configuration into a private empty directory. It uses the
same environment credentials as the BTC5 pilot. It checks the venue's public
region response and the CLOB account's open-position status separately.
Polymarket documents Ireland as frontend close-only with API access. For
Ireland, the account-level CLOB check must still allow opening orders.
[Polymarket geographic restrictions](https://docs.polymarket.com/api-reference/geoblock)

`check-wvm-btc5-access` runs the region, opening-status, exact open-orders and
finalized balance reads without creating configuration or reading a risk profile.

Run the existing `auto-cycle-init` with the generated strategy, sources,
identity and CLOB configurations. `check-wvm-btc5-pilot DIR SERVICE` runs
read-only venue checks and, on success, records a paused check result in the
journal. Supply the generated `pm-signing-key` with systemd
`LoadCredential` or a private `CREDENTIALS_DIRECTORY` for the wallet's
read-only zero-amount authorization challenge. `serve-wvm-btc5-pilot DIR
SERVICE` requires a future first window,
verified reads and a healthy heartbeat before permitting placement. Use a
durable systemd state directory for its run marker, as for Dual MM.
`serve-btc5-pilot` still selects the frozen Dual MM variant.

The WVM service stops placements when the scheduled run ends, a loss limit is
breached or the operator requests cancellation. It then drains orders and
continues accounting and resolution reads for traded windows. Restarting an
interrupted run enters the drain path with placement disabled. The local
fixtures cover frozen activation, independent fill risk, cancellation,
duplicate receipts and journal resimulation.

The BTC5 pilot journal output reports `UNSENT` for a committed local
cancellation of an unsigned order. The `PAIR` line includes the local ID pair,
validation and submission timings, and a static reason or error class if the
operation fails.

Use the local order ID (`#…`) to join `PAIR` to the order state, `MATCH`, and
`FILL` lines. `source=cancel_commit` marks the durable local cancel intent
before sending. `source=POST`, `GET`, or `DELETE` identifies an applied CLOB
reply. A DELETE reply can leave the order in `CancelInFlight` until an
exact-order GET confirms the outcome. `MATCH` is the increase reported by the
CLOB. `source=receipt` on a
`FILL` or `ADJUST` identifies an accounting change derived from receipt proof.
`request_seq` links to the prepared order or cancel request when present.
`evidence_seq` and `decision_seq` identify the raw and derived journal frames.

`seen_ms` is the local Unix time in milliseconds and `seen_mono_us` is
monotonic microseconds since the display logger started. A batch POST shares
one reply observation across both legs. `request_us` spans the synchronous
venue call when measured. `apply_us` spans evidence handling, journal commits,
and application to the account. On receipt lines it starts at proof import,
after trade discovery and receipt acquisition. These fields measure local
observations. Exchange matching time and receipt acquisition latency are
outside these measurements. Display lines are written asynchronously and
can be dropped when their queue fills.

#### WVM latency candidate

The WVM pilot wakes its account owner when paired book frames, Binance closed
one-second candles, control work, or private worker results arrive. Binance
uses one startup history seed and then WebSocket candles. CLOB market metadata
and account proof refreshes remain independent read work. WVM groups the
existing per-instrument balance and authorization aging records into one
durable round, before processing new strategy input when possible. The live
WVM owner also reuses the existing value-checked recovery encodings for
unchanged account fields when calculating each journal digest.

An order's Prepared bytes and cash hold are handed to a background journal
worker. The owner publishes the resulting order only after the writer accepts
the durable proof. Only then can its one-use permit go to the HTTP worker.
The owner resumes consuming feed events while the HTTP request is outstanding.
No second order request can overtake the outstanding request. The WVM order
HTTP connection is reused when available, with its write guard replaced per
request and no retry on ambiguous post-write failure. A private user stream
only prioritizes authenticated order lookups. It does not book a fill or release
funds, and REST recovery and receipt verification remain authoritative.

WVM lifecycle policy version 6 uses a one-second signing slot. Older policy
versions retain their existing signed timestamps, order salts and replay
behavior. When there is no eligible action, the signer can prepare a bounded
Maker candidate per outcome for the next slot. A candidate uses the current
passive price ceiling and risk-sized quantity. Only an exact match with a later
valid strategy input can consume the signature. The real strategy still
selects the price, size, outcome and timing, and its normal risk checks apply.
The request HMAC is built at submission. The runtime reports exact-match hits
and how many came from next-slot candidates. The native `PREPARED` event includes
signing/cache wait and background sync measurements.

### WVM with the BTC5 Paper risk profile

Use `examples/wvm-btc5-paper-aligned-risk.json` as the pilot-prepare profile for
eight consecutive BTC5 windows. Its two explicit null loss limits select the
Paper risk policy. Both fields are required. The shared signal targets 17 shares
and limits market/portfolio open cost to $100/$200 and net exposure to 20/40
shares. Live spending also requires verified available wallet funds. Numeric
pilot loss limits retain their original behavior during both execution and replay.

In Paper-aligned mode, a resolved binary loss stops consuming strategy cost
and direction limits after all orders in that market are terminal, funds holds
are released, and all remaining settled tokens pay zero. Unpaid winning tokens
continue to consume capacity until redeemed. The physical balances, historical
fills, fees and cash remain in the ledger. On shutdown, the live owner verifies
the cash and retained loser balance against reconciled readings at or after the
resolution block. Inspect the projection with `pm-engine wvm-custody-audit DIR`
on a separate journal copy.

### Restarting a WVM owner

The authenticated owner saves a checkpoint after draining, while it waits for
settlement, and at clean shutdown. During a long drain it refreshes the snapshot
after another 32 MiB of WAL. A checkpoint is eligible after venue clearance
with terminal orders and no pending transport, order WAL writes or plan audits.
The snapshot retains balances, holdings, reconciliation state and archived
evidence. Snapshot encoding and disk sync run after quoting has stopped.

The drained owner continues sampling its existing local strategy clock while
publishing the checkpoint, including during disk sync. A real clock step or a
stalled clock sampler still fails validation.

On restart the reader checks the journal prefix, its checkpoint commitment,
the executable and the snapshot, then applies the suffix. Missing, damaged or
incompatible checkpoints fall back to full WAL replay. A crash before the first
eligible checkpoint also needs full replay. The independent `auto-resimulate`
audit always starts at the opening balance. For an existing stopped or drained
journal, `pm-engine live-checkpoint DIR` builds the first snapshot under the
exclusive owner lock.
