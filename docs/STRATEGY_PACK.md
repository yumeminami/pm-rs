# Strategy paper pack

## Purpose

Run the ten wave-1 BTC and ETH five-minute strategies on shared public inputs.
Record decisions, execution coverage and realized paper P&L per strategy.
Replay identical inputs for reproducible comparisons, and use the controls to
check the behavior of the execution model.

## Paper-only boundary

The program design uses public reads and local journals. Strict configuration
rejects unknown fields. A dependency and source check covers the all-features
graph and rejects signing, authenticated execution and related cryptographic
packages. Replay reads its event file with sockets closed. This slice delivers
the core. The program, deployment assets and graph enforcement belong to the
program slice.

## Architecture

One pm-paper-pack process feeds timestamped events to a shared Market. Pack
runs strategies in sorted ID order against that market. Each Account owns
its cash, positions, pending orders, shadow depth, queue state and counters.
An invariant failure stops the affected account and records its reason.

The program has three planned commands. check-config validates a configuration,
replay reads JSONL, and feature-gated serve ingests public feeds. Discovery
starts 20 seconds before each window, retries every five seconds through the
first minute and logs misses. Token streams stop 30 seconds after window end.
Resolution polls start five seconds after window end and retry every 15 seconds
for up to six hours. An explicit outcome settles exposure.

## Events

| Event | Observation |
|---|---|
| WindowOpen | Asset and start identify the window. Carries tokens, tick, minimum size, configured fee rate and optional strike. |
| StrikeKnown | Supplies the Binance strike proxy. |
| Book | Full top-five bid and ask snapshot. |
| Print | Sized BUY or SELL aggressor print with optional replay wallet tag. |
| Spot | One-second Binance close with source close time and receipt time. |
| Tick | Advances deadlines. The first Tick in each elapsed second runs time-based signals. |
| WindowResolved | Supplies the winning side for settlement. |
| FeedGap | Invalidates affected books and cancels related pending orders and quotes. An asset gap also clears spot history. |
| FeeMismatch | Audits a discovered rate that differs from configuration. |

Receipt time is monotonic across the stream. Spot close time stays separate
so a delayed close cannot backdate a decision. Retain up to 60 seconds and
8,192 prints per token, plus the last BUY within the preceding ten seconds
even during bursts. Spot history holds up to 3,600 closes per asset. The market
holds up to eight windows and can evict expired inputs while unresolved
positions remain available for later settlement.

## Strategy trait

The Strategy trait exposes ID and metadata, then receives Book, Print,
whole-second Tick and window-end callbacks. The immutable Ctx exposes
market data to the strategy. Strategies emit Take, Lock, Quote or
CancelQuote. The account sizes and executes the intent and holds at most one
position per window. A maker can accumulate partial fills in that position.

Volatility is the integer square root of the mean squared per-second ppb log
returns, assuming zero mean. Use at least 120 consecutive one-second spot
closes and up to 300. The log series covers ratios within 5% of unity.
The normal CDF uses a generated 0.01 grid, interpolates in ppm and clamps
beyond four standard deviations.

## Fill models

### Taker walk and R33 at the paid price

Record the intended ask at decision. The first token snapshot from decision
plus latency through decision plus 12 seconds inclusive is executable.
Latency defaults to 1,000 ms and accepts 500 or 2,000 ms. Walk up to five
ascending asks, capped at intended ask plus 200 pips, with at most half
each displayed size minus the account's consumption at that price. No
snapshot produces no_snapshot. S034 has a separate absolute cap of 300 pips.

R33 shrinks the model probability halfway toward the paid price. The gate
requires (model − paid) / 2 − fee per share at the paid price to reach
50,000 ppm. Enforce stops at the first rejected level. ReportOnly buys and
records the edge and gate flag per level, including a missing model. S035
checks the equal model and print price at the trigger so a later price drop
cannot turn the required negative control into a fill.

### Lock and stale_leg

S002 signals a complete set when the sum of both best asks and fees fits
under 0.95 USDC. At decision each book must be at most one second old and
the timestamps must be within one second of each other. Otherwise record
StaleLeg. Capture the first eligible snapshot for each leg. Commit both
legs atomically at equal quantity after checking combined cash and the
venue minimum. Report the worst paired edge across the executed levels.
A pair pays one USDC per share at settlement.

### Maker queue PRIM_S

A quote becomes visible after the latency. Replace and cancel use the same
delay, and the old order stays eligible until the transition. Queue ahead at
decision is the maximum of own bid size at the quote and complement ask size
at the complementary price. An improved bid starts at zero. A missing or
more than seven-second-old complement sets q_own_only.

Only a same-token SELL print in the visible interval can allocate volume.
Through-price volume ignores the queue. At the quote price, volume consumes
the queue ahead first and only the excess fills. Each print allocates at most
its own volume per account. Above-price prints, book changes and complement
BUY prints leave the order unfilled. Quote decisions stop at second 270 and
hard expiry is second 275. Apply a $10 order cap, five-share placement minimum,
$30 per-token cap, $50 per-window cap and 40-share imbalance cap. Hold exposure
until settlement.

## Fees

Use the configured BTC rate of 50,000 ppm and ETH rate of 10,000 ppm.
Discovery rate differences produce a FeeMismatch record and counter while
execution uses the configured rate. Taker fees are shares × rate × p × (1 − p)
per level. Round fee and cost up to whole cash micros at each level. Maker
fees are zero.

## Sizing and drawdown

Takers target 1% of starting bankroll plus realized P&L, with a risk-card
multiplier during throttling. Floor the target order to whole shares at the
intended price plus fees. Clip by eligible depth and available cash. A clip
below five shares or a higher venue minimum produces MinSize. Settlement
pays one USDC per winning share and deducts cost and fees from P&L. Positive
P&L counts as a win. Closed-trade equity determines current and maximum
drawdown. Optional cards supply throttle and stop thresholds. A missing card
is surfaced as card_missing and leaves thresholds unset.

## Journal, rotation and disk cap

The program writes one JSON object per line to
accounts/<id>/seg-<8-digit-seq>.jsonl. The first record of each run identifies
the session, version and FNV-1a config digest. Buffer event batches and
sync_data at least every second by default, before publishing a summary
and at shutdown. Rotate at 8 MiB by default or whenever the UTC day changes.
Stop at the 2 GiB aggregate default cap and preserve existing segments.

Core records expose public integers, enums, owned fill vectors and fixed
strings. The program mirrors these fields with Serde so the core avoids a
serialization dependency and the disk schema can carry its own version.
Recovery folds fills and settlements into positions, cash, counters and
drawdown. Restart drops transient orders and records a coverage gap. Report
and ignore a torn final line of the last segment, then start a fresh segment.
Other corruption prevents startup.

## Resource guards

Before opening journals and every 30 seconds by default, run a disk probe
bounded to two seconds. The default free-space floor is 14 GiB. Three
consecutive probe failures stop with disk_unknown. Check resident memory
every ten seconds against a default 256 MiB cap. Guard or journal failures
trigger a clean stop, final sync and summary on a best-effort basis, and
exit 3. Invalid startup input exits 2.

Use one main loop and at most three workers for discovery, spot and
resolution. Bound worker channels at 1,024 events and count drops. Limit
accounts to 128 and journal buffers to 1 MiB per account. The service design
sets Nice=15, CPUQuota=50%, MemoryHigh=320M, MemoryMax=384M, idle I/O
scheduling, IOWeight=10 and TasksMax=64. A STOP file requests a clean stop.
The service uses its own state directory apart from the recorder.

## Summary

Publish JSON and Markdown atomically every 30 seconds by default and at stop,
after syncing journals. Include status, verdict cap, trades, open positions,
wins, hit rate, net P&L, fees, edge per share, drawdown, cash and execution
counters. Include card and feed flags, and report uptime, windows, feed gaps,
disk, RSS and the stop reason. Use UTC milliseconds and fixed +08:00 display
time for Shanghai. Sort the Markdown table by net P&L.

## Wave-1 strategies

| ID | Verdict cap | Live rule and adaptation | Gate |
|---|---|---|---|
| S002 | CONTROL | BTC complete sets at seconds 15–270 with fresh paired books. | ReportOnly |
| S018 | CONTROL | Follow FVM or DSP BUY prints after one second, then apply execution latency. The public wallet feed is missing, so serve reports wallet_feed_missing and produces zero entries. Replay can carry tags. | ReportOnly |
| S019 | CONTROL | Quote the midpoint favourite at seconds 10–269. Improve one tick where the spread permits, within 0.10–0.90 and at least one tick below the ask. | PRIM_S |
| S034 | CONTROL | From second 300, a print at or below 0.03 triggers a capped taker order. | ReportOnly |
| S035 | CONTROL | From second 270, a BUY print in 0.90–0.99 triggers the equal-price rejection control. | Enforce |
| S009 | PAPER | BTC and ETH, seconds 60–200. Trade the preferred side at absolute z of at least 1 and an ask up to 0.85. | Enforce |
| S010 | PAPER | S009 filtered to ETH. | Enforce |
| S012 | PAPER | Seconds 30–60. Lean with a move of at least 5 bps from the opening close and buy up to 0.65. | Enforce |
| S014 | PAPER | Seconds 90–180. Buy the first-minute breakout side after clearing one 60-second volatility unit. Requires all 60 opening closes. | Enforce |
| S089 | PAPER | Seconds 15–45. Trade strike divergence of at least 0.2 full-window volatility units. | Enforce |

K0 is the mean of the 60 one-second Binance closes ending immediately before
the window opens. It proxies the Chainlink TWAP60 strike. The summary carries
k_proxy. Parameters use fixed wave-1 values pending registration cards. Core
exposes model thresholds for program-side configuration. S019 retains the
CONTROL cap under the wave-1 ruling. The general candidate maker tier is
available for future non-control strategies.

## Tests

Core integration tests cover exact fee rounding, latency, price and depth
limits, per-price gating, isolated accounts, atomic locks, the PRIM_S queue,
settlement, risk cards, recovery and fixed-point accuracy. The program slice
adds disk and journal guards, rotation, torn-tail recovery, byte-identical
replay, strict configuration and the dependency-graph self-test.

## Rejected alternatives

- Multiple strategy processes would duplicate public feeds and buffers.
- Shared balances or shadow depth would couple results to account order.
- Quote disappearance and implicit resolution would invent market observations.
- A live execution binary would expand the dependency graph across the paper boundary.
- Automatic deletion would remove journal evidence needed for replay.
