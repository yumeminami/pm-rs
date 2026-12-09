# dual_mm / WVM migration design

## Evidence and full destination

Local source was found on 2026-11-28 under `/Users/a32107/tmp-r4-src-audit` and
older copies under `workspace/fvm-research` and `workspace/fvm-deep/deployed2`.
The former has 2026-11-26 file timestamps and includes the conservative r4
queue/risk corrections. A directory name and mtime do **not** prove current remote
deployment. Pin exact bytes/hashes as a local reference; do not describe it as a
verified current production checkout. Older deployed2 configuration is a separate
historical observation. A current `rsi_params.json` has not been located.

The destination remains the plan's dual_mm/WVM strategy running against a shared
paper/live decision, risk and order core: paired Up/Down books, Chainlink spot and
60s TWAP reference/history, window selection/rollover, all unresolved positions
and reservations, effective configuration, deterministic decisions, journal
replay and strategy resimulation. Python decision parity detects regressions;
it is not fill calibration. Live qualification and real-fill calibration remain
separate requirements. The manual single-instrument paper path remains separate.
The new [paired recorded-input runtime](PAIRED_PAPER_RUNBOOK.md) owns one cash ledger
across outcomes and fixed markets; it does not duplicate independently funded accounts.

## Staged implementation without invented policy

1. Preserve the local source and its call/parameter provenance. Extract selected
   original Python functions through AST for test oracles only. Do not import the
   service modules, start their threads, open their databases or execute trading
   entry points. Test clocks and feed inputs are explicit.
2. Implement deterministic fixed-point equivalents of source `reference_checked`,
   `sigma_timed`, `locked_integral`, `cl_model`, fair-value shrinkage and maker/
   taker decisions with portfolio room. Retain and explain differences, including
   precision, order grids, timestamps and source failure cases.
3. Add paired portfolio ownership to paper and journal all decisions. Then add
   the authenticated PolyBolt reference input path and market/window orchestration
   ([current protocol migration](PAIRED_STRATEGY_RUNTIME.md#current-reference-feed-migration)). Preserve
   manual paper v1 replay. Recovery must not rerun today's strategy/configuration;
   resimulation must use pinned versions and recorded inputs with no network.
4. Run decision comparisons on recorded input windows and obtain real-fill samples
   for independent matching calibration. Shadow/production deployment is not
   implied by the offline work.

The [paired audit](RECORDED_STRATEGY_AUDIT.md) now exports exact pre-policy
snapshots from verified replay, including earlier legs' reservations. It compares
the pinned functions conditionally on that same state. The first real legacy
window contains no ready valuations after receive-time alignment; its all-invalid
decisions do not close step 4 or establish an independently evolving Python
runtime comparison.

The first pure implementation is staged under `pm-oms::strategy`, alongside the
existing pure simulator, with the same no_std/no-I/O/no-float enforcement and no
new dependency. This is an explicit interim packaging choice: default graph is
already 100 packages. The planned standalone `pm-strategy` artifact is still
outstanding; do not evade layer checks, exclude it from an accounting gate, or
silently raise the dependency cap. Extraction into that artifact and its reviewed
release graph remain part of completion, not a reason to invent another strategy.

## Numeric and input contracts

Prices/positions/money retain existing pips/micros. Public model probabilities
and reported volatility use signed parts per trillion (scale 10^12). Internal log
returns and volatility use 10^19 with checked i128 and integer square roots. The
initial all-10^12 model failed low-volatility probes, so it is not retained.
Underlying spot/TWAP inputs are
positive micro-units up to 10^13 (10 million underlying currency units), at most
3600 arrival-ordered samples per history. Out-of-range/insufficient/old input
produces an explicit unavailable reason, never a default fair value.

Log ratios use reciprocal symmetry, a near-one log1p series, range reduction and
the convergent atanh series. Before variance squaring, returns are scaled by a
power of ten until each is <=10^14 internal units, bounding the worst 60-step
variance accumulation. The result is scaled back. For tiny returns no scaling
occurs. Standard deviation splits the price-times-sigma product into quotient
and remainder before applying the variance root, retaining low-volatility digits
without overflowing the intermediate product. CDF z division emits 12 decimal digits by long division, avoiding an
overflowing multiply of high-precision price differences. exp(-x) uses a
bounded small-argument series and repeated squaring. Normal CDF uses composite
Simpson integration with step <=0.01 on |z|<8; tails saturate outside this range.
This is a bounded reference implementation with no speed claim. Compare against
the original Python math.log/sqrt/erf over a deterministic grid and seeded cases;
report maximum observed errors and boundary effects. Do not assert bit parity
with binary floats or let an unexplained numerical drift change an order.
Low-volatility cancellation also affects the source's binary floats. Verify
near-constant histories independently with 60-digit Decimal log/sqrt and exact
input micros; report Python deviations separately instead of fitting its errors.

Match source history semantics: reference picks the latest timestamp <= window
start within 1 second (first arrival wins an equal timestamp); sigma deduplicates
by timestamp with last arrival winning, uses the latest 61 points, >=20 samples,
positive gaps <=2.5 seconds and a newest-sample age <=2.5 seconds. Spot freshness
is 15 seconds. The locked integral is causal step integration with full interval
coverage and gaps <=2.5 seconds. Preserve the source variance branches at 60s
remaining and whole-second model evaluation. Reject future spot observations
explicitly; this is a documented stricter clock check, not implied source parity.

The discovered policies quote only during seconds 30..270 of five-minute windows,
require per-market Chainlink/TWAP-60s text, use an Up/Down fair-value complement,
shrink against the Up midpoint, and include live/pending/retiring reservations
across unresolved markets. WVM's source taker fee is rate*p*(1-p), and its taker
leg reevaluates after latency. These are historical source rules, not verified
current venue fees or market specifications. Parameters must be supplied as a
versioned effective snapshot; source defaults are not silently promoted to the
user's current running settings.

The paired owner now implements [recorded effective revisions](PAIRED_PARAMETERS.md)
with separate BTC/ETH profiles and shared total limits. Its pause/drain updates
retain the same account and bind every later record to the effective fingerprint;
the [authenticated owner](AUTOMATION_PARAMETERS.md) uses the same document.
Deployment provenance and parameter selection on forward inputs remain unfinished.

## BTC5 paired opening

The current Binance-driven BTC5 policy has a separate offline comparison command,
`strategy-btc5-opening INPUT.json`. An optional `sizing` snapshot provides the
inputs to choose an equal quantity for both quotes. Admission includes unsettled costs, outstanding order
reservations, the window loss cap, and the account loss limit. Both orders use
shared cash and the loss check includes a fill of either leg alone. Old unsettled
markets count towards shared cash and downside. They count towards total net
shares while they have outstanding orders.

Use the deployed Python strategy source and local CLOB/spot recordings for the comparison.

```sh
cargo build -p pm-engine --features strategy --locked
python3 scripts/compare_btc5_opening.py --python-repo /path/to/python/source \
  --binary target/debug/pm-engine --sample-ms 50 --with-sizing /path/to/capture
```

The capture directory contains `tape.json.gz` and `spot.jsonl`. The Python
environment needs the deployed strategy dependencies and the `captured_spot`
reader from the Python research tree. The sizing comparison uses six constructed
portfolio states over the recorded books. This verifies prices and admission
given the same inputs. The Rust Binance fair-value model and exchange execution
need their own checks.

The BTC5 batch input also accepts an optional `hedge` case. It supplies confirmed
Up and Down shares, all-in cost, both ask timestamps, visible ask levels, venue
minimums and whether any order can still fill in the current market. The quote
rounds the deficit down to hundredths of a share and reserves the limit price
and a conservative fee bound. It prefers a profitable pair. An explicit
`defensive_loss_cap_micros` permits a separate quote when a full fill improves the
worst outcome and stays within that cap. This value applies after the full hedge.
A partial fill can still leave a greater settlement loss.

The offline adapter makes the quote available for comparison. Live portfolio
admission, completion of the earlier orders, final depth and market-rule checks,
and signed share-limited execution remain the execution owner's responsibility.

Nex sandbox execution requires an approved network route, sandbox credentials,
test collateral and a signing and reconciliation path bound to Polygon Amoy
(`80002`). The authenticated venue code currently binds CLOB and chain evidence
to Polygon production. [Nex sandbox configuration](https://docs.polymarket.com/nex/start-trading)

### Nex connectivity

Run `pm-engine nex-check public` from the host whose outbound IPv4 is on the
allowlist. Use `pm-engine nex-check private-link` from an approved VPC with the
service DNS configured. Once `/health` passes, add a sandbox outcome asset ID to
check `/book` in the same invocation. The command uses the official sandbox TLS
hostname. A public run dials the documented public IPv4 directly, while a
PrivateLink run uses the system resolver. It uses public GET requests without
credentials. [Official network configuration](https://docs.polymarket.com/nex/connect)

`pm-engine nex-prepare ORDER.json [CREDENTIALS.json]` accepts a private piped
signing key. It checks the EOA, V3 post-only GTD limit buy, supplied tick and
minimum size, and cash cap. It signs for Polygon Amoy and returns the same
redacted receipt fields used for order preparation. The optional private Nex
credentials file binds the request fingerprint to its API owner. The offline
preview uses a fixture owner and does not send the order.

Run `python3 scripts/compare_nex_signing.py --binary target/debug/pm-engine` in an
environment with the pinned `polymarket-client==0.20.1` to reproduce the Amoy
signature, order hash and request fingerprint comparisons with public fixtures.

`pm-engine nex-order-status public|private-link CREDENTIALS.json ORDER_ID` uses
the authenticated read path with the fixed Nex origin. The credentials file uses
`api_key`, `api_secret`, `passphrase` and `address` and must be private. The reply
must match the order ID, EOA and API owner. An absent order remains unconfirmed.
Sandbox order dispatch, fills and chain reconciliation still need qualification.

`pm-engine open-orders clob|nex-public|nex-private-link CREDENTIALS.json [QUERY.json]`
reads one page of open orders from the selected venue using its own credentials.
The optional query accepts `market`, `asset_id` and `cursor`. An asset filter
requires the market condition ID. Pass the returned `next_cursor` as `cursor`
to fetch the next page. The output contains order identities, prices and matched
sizes. It omits API owners and does not use the deprecated `associate_trades`
field. This read does not change positions or release reservations.
[Polymarket Get user orders](https://docs.polymarket.com/api-reference/trade/get-user-orders)

## Five active Paper profiles, 2026-12-03

The Ireland systemd inventory showed five Python Paper workers. Dual MM was
running from `workspace-dual-mm-full-window-Yub9Zp`. WVM, ASK FOR APPROVAL, DSP
Hydrogen, and Bosona G2 were running from `workspace-20261202-nLWcV7`. Dual MM
and WVM subscribe to BTC5 and ETH5. The other three subscribe to BTC5. Both
releases use `live-maker-20261130-depth-taker-v1` and the same 757-row eligible
Maker cohort. The dormant Rust Paper units did not furnish a current baseline.

| Check | Evidence | Result |
|---|---|---|
| Dual MM and WVM quote and admission | `compare_paper_mm.py` with each worker's release source, including fixed-point fees and the independent starting cash and exposure limits | 3,600 cases, zero disagreements |
| ASK FOR APPROVAL, Hydrogen and Bosona pure rules | `compare_paper_signals.py` with the deployed source functions | 3,600 boundary/seeded cases, zero disagreements |
| Those three rules on the Ireland Manager's BTC5 books | 346 snapshots from 13:03:11 to 13:09:10 Beijing time, with three constructed inventory states per eligible snapshot and profile | 134 fresh snapshots, 1,206 cases, zero disagreements |
| Hydrogen and Bosona position-aware decisions | `replica_observations` joined to `replica_windows` in the two Paper databases, timestamps 12:15:00 to 13:09:29 Beijing time. Filtered for fresh paired quotes and quantized the supplied pre-decision shares and costs | 1,086 cases, zero disagreements |
| Empirical Maker schedule and fill quantity | Most recent 80 terminal Maker orders per profile in `paper_order_lifecycle`, excluding restart cancellations. Sample from December 2 11:57:57 to December 3 13:20:59 Beijing time | 400 due times matched within 1 microsecond. The 19 matched orders agreed on sample quantity within 1 microshare |
| Public input adapters | `paper-manager-input` executed on Ireland against the production Manager socket. `paper-binance-input` fetched closed one-second BTCUSDT and ETHUSDT klines | Both pairs read successfully. An ETH5 sample with missing books returned `source_hold`. Each Binance response provided 1,000 closes and 941 rolling references |
| Shared-account simulation | `paper-calibrated-replay` checked an order reserving cash across two assets, a rejected order, Maker partial fill, duplicate poll, and a Taker sell with fees | The remaining reservations, inventory and cash matched the fixture |

The pinned Python `paper/signal_paper.py` and `mm_simulation.py` had identical
SHA-256 hashes across these two releases (`0e879680b294f96507c0b84d34727dd0c37dbab8df75cb50449533d5b513df17`
and `32c551523e7aacceb7bf88a05740e94a56ae75429be425d1aa1455184e420a83`). The
cohort `research/btc5_paper_20261130/orders.jsonl` matched the local source at
`e2ba417ff286ae5da7b000b44a9e69a8a798fbf20d3d29376b301cdb84e66cfc`.
The read-only observation exports and comparison outputs remain in the local
`/tmp/pm-rs-paper-comparison.z7eoXA/` directory. The regular fill model in the
deployed releases allows a sampled Maker fill once it becomes eligible before
the deadline. The working Python tree has a later freshness recheck. WVM in
the deployed release records a Taker signal immediately at its signal price.
Keep those model differences explicit when wiring the account owner.

```sh
cargo build -p pm-engine --locked --features paper,strategy
python3 -B scripts/compare_paper_signals.py --python-repo /path/to/pinned-python \
    --binary target/debug/pm-engine --capture /path/to/btc5.jsonl \
    --observations /path/to/observations.jsonl
python3 -B scripts/compare_paper_mm.py --python-repo /path/to/pinned-python \
    --dual-python-repo /path/to/pinned-dual-mm --binary target/debug/pm-engine
```

The decision commands compare like-for-like input. `paper-calibrated-replay`
runs simulated fills and the shared cash account on explicit ordered inputs.
Passing `ORDERS.jsonl PROFILE` after the tape uses the pinned cohort and the
order ID to select Maker evidence inside the replay.
The persistent Paper controller still needs the five profile schedulers,
window settlement, immutable ledger recovery and the Dashboard's historical
and new-trade projection. In particular, the sampled Maker eligibility flag
lives in the Python worker's memory and cannot be recovered from its SQLite
order row while the worker is still running. A handoff must account for those
orders and preserve historical order IDs, cash, holdings and settled results.
The read-only `handoff-baseline.json` snapshot found one pending ASK order and
unsettled inventory in five market windows across Dual MM, WVM, ASK and
Hydrogen, so an empty-account restart would skip active state.
Continuous Python/Rust parity is required before replacing the five workers.
The NEX approval is independent of this Paper work. The Paper candidate can
consume the existing read-only market socket and public Binance API without
venue trading credentials. [Binance Kline documentation](https://developers.binance.com/docs/binance-spot-api-docs/rest-api/market-data-endpoints#klinecandlestick-data)

## Paper service logs

Set `"readable_journal": true` in the Paper service settings to emit dated
Beijing-time rows. WVM and Dual MM use the same action column for decisions,
orders, fills and settlements. A `SETTLED` row follows the journal commit and
shows the market window, winner, payout and net PnL.

On the host, with `scripts/polybot-paper-logs` installed on the command path:

```sh
sudo polybot-paper-logs both -f
sudo polybot-paper-logs wvm --settlements -n 30
```

The command colors action labels on terminals. It reads the systemd journal and
also formats historical WVM JSON records. The system journal retains diagnostic
rows according to its host configuration. The Paper PMJ contains the committed
order and settlement events.

## Acceptance and current omissions

Reproduce all component checks without credentials or network inputs:

```sh
bash scripts/ci_strategy.sh
```

Set `PM_STRATEGY_EVIDENCE_DIR` to a local directory to retain the four comparison
reports. CI requires identical complete Rust output hashes across debug/release.
The current [local validation record](evidence/strategy/README.md) separates source
parity, deliberate numerical/causal differences and unimplemented runtime work.

For separate reports:

```sh
cargo build --release -p pm-engine --features strategy --locked
python3 scripts/compare_strategy_model.py --output /tmp/strategy-model.json
python3 scripts/compare_strategy_policy.py --output /tmp/strategy-policy.json
python3 scripts/smoke_strategy_cli.py
```

`strategy-model INPUT.json` and `strategy-decision INPUT.json` are bounded offline
batch commands. Both require `{ "version": 1, "cases": [...] }`, reject unknown
fields and extra arguments, limit the file to 16 MiB and the batch to 4096 cases,
and return explicit ready/unavailable results. The scripts supply executable input
schemas and fixed seeds. The `strategy` feature adds no dependency, paper service,
market reader or execution authority; it keeps the default 16 / 100 package graph.
The pure functions are also included in default workspace/layer checks.

The first decision API consumes an explicit unresolved portfolio snapshot (at
most 128 markets and 512 reservations). It computes **one outcome at a time**.
The caller must apply Up's reservations/cancellations/executions before evaluating
Down, in source order. It cannot evaluate both independently against the same
available cash. All open, latency-pending and cancel-pending buys remain reserved;
only a cancel whose effective time has arrived is excluded. Existing maker queue
ownership is preserved by ID, never recreated when keeping an order.
The `cancel_ready_ms` field models the source paper latency only. A live adapter
must keep uncertain orders reserved until actual cancellation evidence permits
release, and must never treat a predicted time as exchange acknowledgement.
The complete WVM pass is maker Up, maker Down, taker Up, taker Down. The offline
oracle freezes wall time per decision; it does not reproduce the source's multiple
wall-clock reads drifting during one callback. The future runtime must bind one
recorded decision clock and apply latency exactly once.

Quantity is floored to share micros. Reservation cost products are accumulated
before division, so sub-micro costs do not create extra capacity. Decimal prices
use deterministic ties-to-even rounding to 0.001, while the source uses Python
binary floats; decimal tie differences must be recorded, not silently tolerated.
Model inputs use exact micro prices, with out-of-contract source samples reported
separately. Observed numerical errors do not establish a global analytic bound.

WVM maturity produces a FOK **proposal**, not a fill or a ledger update. The
decision consumes the old pending proposal before recomputing room and requires
fresh, causal depth at or after its ready time. The source's lack of a future-depth
check is intentionally tightened. A caller may mark a token taken only after
the execution/ledger path confirms a fill. The `paired-paper` runtime now connects
these functions to the shared account and matcher on normalized recorded inputs.
This boundary keeps strategy proposals from inventing executions.
Proposals also require downstream instrument tick/lot/minimum-size checks and
authoritative risk approval. Returning a positive micro quantity does not prove
it satisfies a venue's placement grid.

Each stage needs source-backed decision vectors, failure/boundary cases and an
executable comparison path. Coverage is reported per stage, not as a completed
strategy system. Paired recorded-input execution, durable recovery and policy
resimulation are implemented. The [paired-stream service](PAIRED_STREAM_RUNBOOK.md)
adds authenticated reference facts, both public books and durable control sessions.
The optional [cycle policy](PAIRED_CYCLE_RUNBOOK.md) now discovers and rotates finite
market windows and accounts for explicit paper payouts. [Settled-market archival](PAIRED_MARKET_ARCHIVE_RUNBOOK.md)
preserves the account beyond the resident market/execution limits. [Effective parameter revisions](PAIRED_PARAMETERS.md)
support independent BTC/ETH profiles within that account. The shared
[maker submission contract](POST_ONLY_EXECUTION.md) preserves post-only through
paper and authenticated order boundaries. The [automatic authenticated owner](AUTOMATION_SERVICE.md)
now connects signed maker and explicit V3 cash-budget taker orders to that shared
account, with receipt-backed conversion, cost release and optional closed-market
retirement. The [paired cash-budget adapter](PAIRED_BUDGET_TAKER.md) now models the
same explicit gross-cash contract and books actual improved-price shares through
the existing matcher. Recorded real-input comparison, soak
qualification, standalone package, calibration and live gates remain required.
See [runtime design and limits](PAIRED_STRATEGY_RUNTIME.md) and the
[current FVM target](FVM_IMPLEMENTATION.md).

### Persistent calibrated Paper profiles

The Paper runner is built with `--features paper,strategy`. One owner holds one
PMJ account. It reads the existing Manager Unix socket and public market data.
The runner uses the historical Maker samples, fresh-depth Taker limits and the
WVM immediate Taker path. The WVM immediate path does not consume a calibrated
sample index. ASK, Hydrogen and Bosona recheck constraints at delivery.

Dual MM and WVM read completed Binance BTCUSDT and ETHUSDT one-second candles
from the public Spot WebSocket. The first window with a qualifying opening
reference needs 60 contiguous closed candles before opening. Missing closes,
stale data, or a disconnect prevent new quotes until the stream is ready again.
The Paper reference worker never backfills candles through REST. Polymarket
book and settlement reads keep their existing sources.

```sh
cargo build --locked -p pm-engine --features paper,strategy
pm-engine paper-calibrated-init PAPER_DIRECTORY opening.json
pm-engine paper-calibrated-serve PAPER_DIRECTORY settings.json
pm-engine paper-calibrated-mm-replay PAPER_DIRECTORY settings.json tape.json
pm-engine paper-calibrated-info PAPER_DIRECTORY
pm-engine paper-calibrated-export PAPER_DIRECTORY receipts.jsonl
```

The five opening profile identifiers are `dual_mm`, `wvm`,
`ask-for-approval`, `dsp-hydrogen` and `bosona-g2`. An opening includes cash
and can carry unresolved positions, cost basis, the existing order watermark,
settled P&L for the UTC day, and earned and credited rebates. The Python
repository provides a read-only SQLite opening exporter and a Dashboard
projection reader. The exporter requires a consistent snapshot with no in-flight
Paper orders from the outgoing worker. It restores the WVM outcomes that have
already used their immediate Taker entry for a window.

Settings select the Unix socket, cohort file, profile limits and rules. Optional
`start_at_window` and `stop_at_window` restrict new simulated orders to
five-minute window starts. Existing orders can finish and settled payouts still
enter the account. `mm_override_file` reads the deployed MM lot, spread and
shrink parameters, along with WVM's taker edge. `projection_file` must be
beside the journal. On restart the engine rebuilds this JSONL file from validated
PMJ history, then appends receipts after each commit. Inspecting or exporting
a journal directly requires its active owner to be stopped.

For Paper settlement the runner verifies the condition, market slug and both
outcome token IDs against the public CLOB market. It requires a closed market
and exactly one winning outcome. The journal stores the observed winner and
response hash. Live execution and redemption use their separate evidence path.

Dual MM and WVM can use the same optional settlement guard. The guard sizes new
orders against the worse of the two payouts, with each working order able to
fill independently. Once confirmed inventory guarantees a profit, new orders
must preserve at least a breakeven settlement. At the configured take-profit
level, the planner stops placing new orders for that market. The existing
`wvm_guard` settings name also works.

```json
{
  "settlement_guard": {
    "window_loss_micros": 7500000,
    "take_profit_micros": 15000000
  }
}
```

For WVM, `"taker_arrival_ms": 750` is an optional simulated delay with this
guard. A delayed Taker checks its original price limit and available top-of-book
size at delivery. Depth must be received since submission and be at most 750 ms
old at delivery. Missing, stale, or incompatible liquidity produces no fill.
Choose the delay as a test assumption and record it with the run. Maker fills in
the Manager service still use historical samples. Use the evidence replay below
to test whether conclusions survive queue consumption and cancellation timing.

The Ireland shadow run on 2026-12-03 produced 66 simulated fills across the five
accounts. After restarting the shadow workers, the same journals reconciled 14
markets and the existing Dashboard queries could read the projected history.
That cold start had a different account basis, and WVM's deployed overrides
were initially missing. A separate warm run used SQLite snapshots and the
effective live Paper parameters for both market-making profiles.

The Dual MM and WVM offline comparison runs the same multi-market planner and
Maker delivery code as the Rust owner. Each frame supplies BTC5 and ETH5 books,
their timestamps and the unshrunk model estimate. A frame can be marked
`poll_only` to deliver orders while strategy decisions are asleep. The Python
oracle loads the deployed quote, risk and simulated delivery code. The report
checks each order, Maker terminal receipt, fill and ending cash. Use
`scripts/compare_paper_mm_runtime.py --help` for the inputs. Provide an exported
`--opening` to reuse the deployed holdings, fees and Maker sample sequence.

### Evidence-driven execution candidate

Dual MM and WVM can now compare the existing history-sampled model with a
market-evidence model using the same planner and durable account. Use a fresh
Paper directory for each run. Add this section to the candidate replay settings:

```json
{
  "evidence_execution": {
    "arrival_ms": 250,
    "maker_lifetime_ms": 1000,
    "cancel_ms": 100
  }
}
```

These values are illustrative. Freeze them from an earlier calibration period
before scoring independent windows. Keep the remaining strategy settings and
starting holdings the same across both runs.

In `paper-calibrated-mm-replay`, each frame can carry an `evidence` array with
market input received after the prior frame and through the current frame.
Every item has `at_ms` (local receive time) and `input`:

- `{"kind":"depth","token":"12345","bids":[[4500,100000000]],"asks":[[4700,8000000]]}`
- `{"kind":"trade","token":"12345","print_id":"feed-47","matched_ms":300399,"aggressor":"SELL","price_pips":4500,"size_micros":60000000}`
- `{"kind":"gap","token":"12345"}` invalidates depth and cancels that token's simulated orders.
- `{"kind":"cancel","id":21}` starts the configured simulated cancellation latency.

Use source-order receive timestamps. The print source timestamp prevents
pre-arrival trades from filling the quote or advancing a queue measured later.
The input must provide canonical print identities per market. An upstream
normalizer is responsible for collapsing mirrored outcome views and retaining
distinct fills within a transaction. A print key repeated unchanged is ignored.
A conflicting payload for that key fails the batch. The base candidate uses
only the supplied maker-side book for each print, so it may underfill when a
complementary trade cannot be attributed. Feed gaps and late public prints are
modeled conservatively and cannot confirm exchange allocation.

Resting orders share one conservative visible-depth queue per token. Prices and
depth changes alone do not create fills. Taker orders arrive against the latest
causal snapshot, walk across levels within the limit, and deplete shadow depth.
Each actual simulated fill is committed separately with its own fee and partial
reservation update. The WVM strategy replay submits FAK Takers. For a frozen
order comparison, `paper-calibrated-apply` also supports `evidence_order` events
with an explicit `full_taker: true` for FOK orders. Official result observations
can be supplied in the frame's `settlements` array with condition ID and
payout evidence. Orders outside the recorded depth coverage are not filled.

The PMJ transcript contains nested `reports` for simulated acceptance, fills and
terminal outcomes. Read them with `paper-calibrated-export`. The existing online
Manager runner requires a sequenced market-evidence adapter before enabling
this mode. It rejects evidence settings or a journal from this mode instead of
falling back to sample-based fills. The deployed Dashboard projection still
uses legacy Paper receipts. This replay verifies execution behavior and is not
evidence of the actual venue queue or of profitability.

### OKX and Hyperliquid BTC outcome Paper

`pm-engine paper-calibrated-external-serve DIRECTORY SETTINGS.json` creates or
resumes one BTC Paper ledger for the configured venue. The initial baseline
uses the shared Dual MM Maker planner with the venue's own midpoint, since the
existing Binance/TWAP signal was built against Polymarket settlement. The
external profiles use separate balances and market identities. They never
enable the authenticated exchange clients.

OKX BTC5 uses its rolling Up/Down series and the exchange's finalized outcome.
The Hyperliquid adapter discovers a five-minute BTC perpetual candle-close
threshold, inside the five-minute observation window, and obtains the
published HIP-4 settlement fraction. These products can resolve differently.
OKX uses the published Maker coefficient with settlement fee waived.
Hyperliquid uses zero entry fee and the explicitly configured settlement fee
assumption. The included profile uses 700 ppm of winning payout. This is a
Paper assumption and does not represent a verified private account fee tier.

Each venue uses one canonical Up/Yes book and visible queue. A simulated No
buy uses the opposite side of that same book. A public execution is therefore
counted once. The OKX profile with `okx_websocket` enabled uses public
`books5` snapshots and `trades-all` events on port 443. Public REST discovers
instruments and fetches official settlements. Settlement requests run outside
the execution loop. The Hyperliquid profile uses public REST snapshots and
trade histories. Paper uses observed receipt time and venue trade time to
check the quote's eligibility. Missing or stale depth, a stream disconnect,
or truncated REST history fences current simulated quotes. A new quote can
only consume trades at or after its own effective arrival. The strategy
preserves an isolated PMJ journal. The model estimates queue position from
public data.
