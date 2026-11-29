# Paired strategy on recorded inputs

`paired-paper` automatically drives the pinned r4 fair-value, maker and WVM taker
policies through one shared cash account and separate outcome inventories. It is
an unsigned, uncalibrated experiment on normalized recorded inputs. It does not
connect a reference feed, discover markets, sign orders or contact an exchange.
The existing manually controlled public-stream `paper` mode remains separate.

## Run the synthetic example

```sh
cargo build --release -p pm-engine --features paired-paper --locked
mkdir -m 700 /tmp/paired-demo
target/release/pm-engine paired-init /tmp/paired-demo/account fixtures/paired/config.json
target/release/pm-engine paired-apply /tmp/paired-demo/account fixtures/paired/events.json
target/release/pm-engine paired-info /tmp/paired-demo/account
target/release/pm-engine paired-resim /tmp/paired-demo/account
```

The fixture starts with 10 collateral units. After 250 ms and a fresh ask, the
taker buys 10 Up shares at .45. The **historical configured** curve fee is .1584,
so after explicit simulated finality the single cash account has 5.3416 units and
10 settled Up shares. This is synthetic arithmetic, not a current venue fee quote
or a profitability estimate. `paired-apply` can retry the identical whole file:
already committed events do not repeat orders, fills or fees.

Every output includes `input=recorded-normalized`, `calibration=uncalibrated`,
`live_authority=false`, policy/config identity, clock/sequence, valuations,
decisions, resident orders, lifetime order counts, execution rows and account balances. `paired-resim` additionally
requires all newly computed decisions, execution changes and state digests to
equal the journal. `paired-info` recovers using recorded decisions, without
calling the policy. Both remain subject to the persistent parent-directory STOP.

`paired-audit DIR OUTPUT.jsonl` exports the exact pre-operation policy inputs
during verified resimulation. It requires an exclusive journal open and a new
output outside that directory. The [audit runbook](RECORDED_STRATEGY_AUDIT.md)
explains completion checks, Python comparison, and the separate input-quality gate.

## Input and execution contract

Configuration supplies the opening cash, matching model, fixed markets, effective
parameter reference and exact integer parameter values. Markets specify paired
unique token IDs, BTC/ETH reference series, a 300-second model window, explicit
quote start/end, price tick and minimum share size. The checked-in values are test
parameters; current deployment overrides have not been established.

An input file is `{"version":1,"events":[...]}`. Each event has a globally increasing
`sequence` beginning at 1, a nondecreasing `at_ms`, and a tagged `input`. The owner
commits each event separately, including its automatic decisions. Earlier valid
events stay committed when a later event fails. A duplicate sequence must contain
exactly the same normalized event. Files are bounded to 16 MiB and 4096 events.

`paired-apply-lines DIR EVENTS.jsonl` accepts the same events one per line, up to
256 MiB / one million events / one MiB per line, through one open owner. It
preflights framing/schema/order before opening the journal; semantic failures can
still commit a prefix. Exact retries remain supported. The [capture adapter](CAPTURE_REPLAY.md)
feeds recorded raw stream inputs with explicit availability and source fences.

| Input kind | Fields and meaning |
| --- | --- |
| `reference` | `symbol` (`btc`/`eth`), `twap` boolean, `points` pairs `[source_ms,price_micros]`; append in arrival order, keep latest 3600 arrivals per series |
| `reference_gap` | `symbol`; clear both reference histories and fence all associated paired books/orders |
| `book` | `market`, `leg` (`up`/`down`), `source_ms`, complete `bids`/`asks` arrays of `[price_pips,qty_micros]`; at most 1024 levels per side |
| `book_gap` | `market`; discard both books and all pending/live quotes for that market |
| `trade` | `market`, `leg`, `source_ms`, `sell_aggressor`, `price_pips`, `qty_micros`; one shared-volume public trade print, subject to causal checks |
| `clock` | Advance explicit processing time, due arrivals/cancels/expiry and strategy decisions |
| `pause` / `resume` | Pause cancels simulated orders; resume can place only with complete fresh input coverage |
| `restart` | Pause, cancel, clear reference and book coverage; retain inventory, executions and terminal identities |
| `finality` | `execution` ID and `reversed` boolean; explicit simulated final/reversed evidence, never chain evidence |

Timestamps are Unix milliseconds. Probability/parameter rates use 10^12 units;
share/cash/reference prices use 10^6; order prices use 10^4. Future source inputs,
crossed/invalid books, unknown identities and conflicting finality are rejected
atomically. The current normalized adapter requires upstream capture to provide
ordering, identity and gap facts; it does not validate raw PolyBolt or CLOB frames.
Do not feed float-parsed prices or an unaudited trade-side interpretation into a
claimed production evaluation. The next raw-feed adapter owns that boundary.

Every event evaluates maker Up, maker Down, taker Up, taker Down, for markets in
configuration order. Each step sees all previous reservations and fills across
markets, including unresolved inventory after its window closes. Both outcome
books must be at most 2 seconds old and have both sides. Model coverage uses the
pinned source rules. Unavailable valuation inhibits placement and requests maker
cancellation; an explicit gap fences simulated orders immediately.

Maker price must match the market tick; quantity is rounded **down** to .01 share
and checked against the configured minimum. Cash includes limit cost, configured
fee and a per-order .008192 collateral rounding cushion (at most 4096 fills, each
rounding cash and fee by less than one micro). That cushion is reserved inside both
market/total cost limits as well as available cash, so fragmented fill rounding
cannot spend past a configured cost cap. Funding may reduce a new proposal;
it cannot resize a matured FOK. A retiring maker keeps its hold until its simulated
cancel deadline. Keeping a maker preserves its queue/order ID.

The historical 250 ms policy latency is applied once. A matured taker requires a
fresh depth observation timestamped at/after its deadline and rechecks limit,
edge, depth and risk. The matcher must actually fill its FOK before `taken` is set.
Shadow depth prevents repeated spending of the same displayed liquidity. Maker
fills use the selected conservative/optimistic queue model and never come from a
quote alone. Prints older than the latest depth cannot consume its queues.

Fills immediately debit shared available cash but credit only provisional shares.
Finality can settle or reverse them; repeated identical finality is idempotent and
conflicting terminal evidence fails. A reversal cancels any remainder of its order.
With a fixed-market configuration, the runtime does not automatically resolve or
redeem markets or realize PnL. The optional cycle policy adds explicit public-result
paper payouts. All unresolved costs stay in global strategy risk; elapsed market time releases no
inventory or cash. [Terminal order objects are archived](PAIRED_ORDER_RETENTION.md)
when resident history fills, with exact retirement recorded alongside decisions.
Their original specifications remain in the journal, and execution identities,
unsettled balances, active orders and matcher queues remain in memory. INFO's
`orders` contains resident objects; `order_retention` exposes lifetime counts.

## Recovery and qualification

The owner uses one PMJ1 writer, a distinct `paired_json=` opening/event schema,
bounded planning clones and commit-before-publication. Records include concrete
decisions and changed execution rows, not just policy inputs or a final hash.
Recovery verifies the frozen paper execution model against those execution facts.
Policy resimulation is separate. A simulated process crash followed by reopening
the timeline cannot issue an external request; no such client is constructed.

```sh
bash scripts/ci_paired.sh
```

Validation covers shared funds, source decision ordering, pending/cancel holds,
maker identity, FOK/finality, coverage and malformed input, debug/release equality,
whole-file retry, more than 1024 created orders, archived-fill finality, and SIGKILL
after durable decision/fill/retirement commit. Limits and design
tradeoffs are in [the runtime design](PAIRED_STRATEGY_RUNTIME.md); exact results are
in [the local validation record](evidence/paired/README.md).

The [paired-stream service](PAIRED_STREAM_RUNBOOK.md) now adds authenticated
reference ingestion, both public books and durable input provenance to this owner.
Still required for the complete trading system: verified current parameter provenance,
settlement availability beyond the finite [cycle experiment](PAIRED_CYCLE_RUNBOOK.md),
actual-fill calibration,
standalone strategy/replay artifacts, performance/soak qualification and the live
gates. This runtime is an executable integration step, not industrial qualification.
[Settled-market history](PAIRED_MARKET_ARCHIVE_RUNBOOK.md) now reclaims eligible
cycle markets and executions while retaining one account and historical checks.

Effective BTC/ETH parameter revisions can be inspected and changed while retaining
this account and its unresolved positions. See [effective parameters](PAIRED_PARAMETERS.md)
for offline and service commands, pause/drain requirements and historical compatibility.
