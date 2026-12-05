# Sage wave-1 strategy paper pack

The binding inputs are WAVES_LIVE_PAPER.md (SHA-256 prefix 1d918314),
WAVES_LIVE_PAPER.csv (370bd684) and LIVE_PAPER_ACCEPTANCE.md (775b2fc5),
as extracted in SPEC2.md on 2026-12-05. Apply SPEC.md where the binding
extract leaves it unchanged.

## Core and program boundary

pm-strategy processes public observations into simulated orders and plain
journal records. The core is no_std and deterministic. Prices, quantities,
cash, and probabilities use integer units. The program supplies timestamps,
validated cards, live or replay observations, and official resolution.
Market observations are shared. Each account owns its own balances, risk,
orders, depth consumption, and queue state. An invariant failure halts the
affected account. This change delivers the core. Feed and journal I/O,
registration CLI, card files, deployment, and leaderboard generation are
program work.

| Input | Core interpretation |
|---|---|
| WindowOpen | Window identity includes asset, open second and horizon. Includes tokens, tick and minimum size. An optional discovery strike is a proxy. |
| VenueTrade | Coinbase, Hyperliquid or Binance last trade with receipt time and spot price in cash micros. |
| StrikeKnown | Carries strike, source and publication receipt time. The first Gamma strike takes precedence. |
| Book | Receipt timestamp, freshness flag and full sorted displayed depth per side. Decision evidence copies the first ten levels per side. |
| BookVerified | REST comparison verified the current book and refreshes freshness. |
| Print | Taker BUY or SELL, token, price, size and optional replay wallet tag. |
| FeeSchedule | Live market rate, exponent and taker-only flag. |
| ClockSkew | Absolute skew from the program's Gamma clock check. |
| FeedGap | Discards affected books and cancels dependent orders. An asset gap also invalidates venue trades. |
| Tick | Closes the receipt timestamp after all observations at that time. Supply a Tick at each whole second for the decision grid. |
| WindowResolved | Official winning outcome. Positions can settle after their market inputs age out. |

S1 uses the median of at least two venues observed in the previous two
seconds. Dispersion uses millionths of a basis point. The core keeps up to
3,600 one-second samples. A missing composite leaves a missing sample.
sig1 is the centered population standard deviation of one-second log
returns in the trailing 1,800 seconds and requires 900 returns. Khat is the
mean of the 60 samples through the opening second. Models use the integer
normal CDF and log ratio, with TWAP fair value from the last 60 seconds of
the horizon. At expiry the TWAP model is an indicator. The midpoint
requires two sides, a spread of at most 0.10, and a book within three
seconds or a REST verification within 15 seconds.

## Execution and risk

The R33 taker gate uses `E_mid = 0.5*p_model + 0.5*pm - a - fee(a)`.
Here `pm` is the decision-time market midpoint and `a` is the candidate
ask. Solve for the greatest tick where `E_mid` is at least 50,000 ppm.
Reject if that price is below the best ask. The IOC limit is the smaller of
that tick and the best ask plus 200 pips. At order readiness, walk fresh book
snapshots received no later than
decision time plus account latency, measured in milliseconds. The snapshot
deadline is three seconds after readiness, capped at window close for regular
entries.
S034 can observe the post-close book. Expiry without a qualifying snapshot
records `no_snapshot`. Spend
up to the target using all displayed size on primary accounts. Partial fills
are valid at five shares or the larger venue minimum. Realised edge uses
the volume-weighted average execution price and the decision-time midpoint.
The decision record evaluates both edges at the decision ask. Only
`e_mid_ppm` controls admission. The paid-price comparison `e_paid_ppm` is
informational. A gate or limit violation halts the account with InvalidBug.
S002 checks paired quotes at decision and books an atomic complete set.
S034 caps the execution price at 300 pips. S035 audits the required rejection
at the trigger price.

Size takers at 1% of closed-trade equity, floored to whole shares using the
limit including fees, then apply the card's throttle multiplier. Allow at
most three submitted IOC attempts and one filled entry per window. Taker
fees and debits round up per fill level. Maker fees and rebates are zero.
Every new order requires a verified registration applicable at receipt time
and a matching live fee schedule no older than five minutes. The core uses
the binding exponent-one fee formula and latches a mismatch for the affected
asset and horizon for the life of the account. A spot outage longer than five
seconds pauses new orders until 60 continuous healthy seconds. A book gap
blocks entries in that market. Estimated clock skew above 250 ms pauses new orders. Drawdown throttling clears strictly below half its card threshold.
A candidate drawdown stop is permanent. Drawdown is the difference between
the peak and current closed-trade equity divided by the peak, rounded down
to ppm. S002, S018, S019, S034 and S035 are exempt from drawdown throttle
and stop verdicts. S019 pauses new entries at 25% drawdown, clears working
orders, journals `paper_stop`, and keeps the CONTROL label. Open positions
continue to settle and replay recovery preserves the pause. Official resolution pays one USDC per winning
share without an exit fee. Unresolved positions stay pending and do not
contribute to closed-trade counts.

M1 posts a bid after the account latency and rejects a cross at submission
or visibility. At visibility, Q0 is the larger of own displayed bid size
and complement ask size at the complementary price. A missing complement
or one beyond the three-second receipt age skips the quote with
`complement_stale`. A price beyond displayed depth on either side skips with
`queue_unknown`. A same-token sell or
complement buy at the corresponding price advances the queue after an
own-level reduction of at least half the print size or a clear within 250 ms
before or after the print. Same-millisecond changes cannot confirm a print.
A confirmed through-price sell with the level cleared fills the remainder.
Ordinary cancellation leaves a visible quote live for at least one second.
Print eligibility begins at visibility and ends at the earliest of effective
cancellation, the card cutoff, and window close. Valid prints still fill
while cancellation is in flight and before those cutoffs. Cancel
remaining dust below five shares. Paired makers merge equal inventory at one
USDC per set as an accounting event with zero simulated gas. The remaining
single leg settles separately.

Pack::with_shadows builds fresh strategy instances using the same card
factory and separate accounts. IOC variants are L500, L2000 and Depth50.
Maker variants are S1 optimistic without book confirmation, S2 with 150%
starting queue and S3 with two-second latency. The program journals these
under the corresponding @L500, @L2000, @D50, @S1, @S2, and @S3 suffixes
and excludes shadows from verdicts.

TODO for the offline summary tool. Include a sensitivity column using a
book-drop confirmation threshold of at least 100% of the print size.

## Strategy roster

| ID | Market | Rule |
|---|---|---|
| S002 | BTC 5m | Atomic complete-set control. |
| S018 | BTC and ETH 5m | Card retained as a replay-only tagged wallet-follow control. Disabled in the deployment config and excluded from wave-1 results. |
| S019 | BTC and ETH 5m | Favourite-quote control using M1. |
| S034 | BTC and ETH 5m | Post-window low-price control. |
| S035 | BTC and ETH 5m | Equal-price rejection control. Any trade is control drift. |
| S066 | BTC and ETH 5m | Three-second spot jump with fair value leading the book. |
| S029 | ETH 5m | Late TWAP taker using a Gamma strike. |
| S099 | ETH 15m | Late value taker using the 15m Gamma strike and a final-minute TWAP model. |
| S083 | ETH 5m | BTC-led ETH projection with a fixed-point exponential. |
| S077 | BTC and ETH 15m | Normal-model lean at the first healthy second of each checkpoint. |
| S068 | BTC and ETH 5m | Fade extreme two-token flow using FVn. Disabled until both q90 values are fitted on TRAIN D1. |
| S101 | BTC and ETH next 5m | Project the next strike and act ten seconds before open using the next market's streamed book and fee. |
| S021 | ETH 5m | Join one side using FVn and M1, with delayed cancellation and one repost. |
| S024 | ETH 5m | Early locked-discount pair. An ineligible follower bid can be retried through second 15. A single filled leg has a 240-second cutoff. |
| S022 | BTC and ETH 15m | Two-sided FVn-discounted bids and checkpoint repricing. |

Controls always have a CONTROL verdict ceiling. Candidate takers have a
PASS_PAPER ceiling. Candidate makers have a PASS_PAPER_M ceiling and the
queue-modeled label. Enabled strategies require a complete card with typed
strategy parameters. Runtime startup fails for missing or invalid parameters.
S068 q90 values use cash micros. A primary control mismatch invalidates the
run, records the control ID and reasons in `summary.json`, and puts an
invalid-harness banner at the top of `summary.md`. Candidate verdict ceilings
become `NOT_EVALUABLE` with reason `control_mismatch`. Disabled controls and
expected drawdown pauses do not invalidate the run.

## Evidence and program obligations

Core records expose the decision timestamp and slug, strategy and account
variant, registration data, strike and proxy, price composite and venue
ages, volatility, model values, selected midpoint and margin, both books,
order sizing, and execution and settlement details. S066 records the time
for the Up midpoint to reach the decision's modeled Up fair value. S099
records top-five dollar depth. S101 records projected strike, subsequent
Gamma basis, pre-open depth, and seeded quotes. Maker records report queue
changes and time to first fill. Pair records provide accounting merges, the
first matching fill across legs, and separate single-leg P&L. The program
computes decision hashes and writes one shared heartbeat per second.

The program uses append-only card registration and verifies canonical JSON
hashes, registry chain integrity, and runtime SHA at startup and hourly.
Registration requires the pack config and skips disabled IDs with a log
message. Each ID binds once. A changed card or build requires a new ID.
A duplicate ID makes the registry unreadable, even with a valid hash chain.
Card hashes use sorted keys, compact separators and unescaped Unicode in
UTF-8. Run `scripts/card_hashes.sh` to print the template hashes. Registration
replaces each enabled template's `PENDING` runtime SHA before hashing the
bound card.

The card schema allows `expected_edge_pp = "unknown"` for wave-1 PAPER
registration. Before any live ask, pre-register a numeric `expected_edge_pp`
under a new card ID.

Journal segments rotate at every UTC hour and at the configured byte limit.
Each segment header carries the previous file hash. Recovery folds durable
fills, merges, settlements, and statuses. Restart drops transient orders and
records a coverage gap. Recovery reports torn tails and keeps their original
bytes. A missing or invalid card, a registry or build mismatch, unsupported
risk or sizing, or corruption in an account's records or segment links
quarantines the strategy and all its shadows. The other strategies continue.
The pack lists quarantines in both summaries and logs each once per run with
its file path and journal line when available. Quarantined strategies are
excluded from results. A quarantined enabled control invalidates the harness.
An unreadable or corrupt registry or corruption in the shared journal stops
the pack. A corrupt segment header on line 1 of any journal still stops
the entire pack during recovery. The atomic summary includes
closed-segment hashes. The 14 GiB disk floor and existing resource guards
apply to the whole pack. The pack runs below wsrec in CPU priority. Its unit sets
a 25% CPU quota, CPU weight 20, and nice level 15. Live discovery covers both
horizons and discovers the next 5m market at least 60 seconds before open.
The program supplies REST book
verification, fee refresh, clock skew observations, and explicit outcomes.


Each account stream, including each shadow, has a 128 MiB
`budgets.account_journal_cap_bytes` budget. Reaching it quarantines that
strategy and all its shadows with reason `journal_cap`. The pack retains
account evidence and records the pause across restarts. Other strategies
continue. Heartbeats are diagnostics. The separate 128 MiB
`budgets.heartbeat_cap_bytes` budget evicts the oldest closed heartbeat
segments first. The active heartbeat segment stays available, so a single
oversized row can briefly exceed the heartbeat budget.

The deploy defaults budget about 6.6 GiB of journal storage at capacity.
There are 13 enabled strategies with one primary and three shadows each.
The arithmetic is 13 × 4 × 128 MiB for account journals plus 128 MiB for
the shared heartbeat, totaling 6,784 MiB (6.625 GiB).

The replay fixture with the deploy roster measured 3,152 bytes for one
closed S002 trade, including headers and the session record. A second run
using the same fixture with one Tick per second wrote 367,181 heartbeat
bytes over 337 seconds, about 1.09 kB/s or 94 MB/day. For sizing, allow
3.2 kB per opportunity, 1,536 opportunities per day per stream
(two assets, 288 five-minute and 96 fifteen-minute windows per asset,
counted once each in the current and next phases), and 52 streams
(13 primary accounts and three shadows each). This gives about 256 MB/day
of account evidence and 350 MB/day of total writes before heartbeat
eviction. At that rate an account stream takes about 27 days to reach its
cap, and 1,600 trades use about 5 MB. Heartbeat eviction begins after about
1.4 days. These estimates use the fixture's record sizes and assumed
decision frequency. Live decision volume and diagnostic payloads can vary.
A zero disk floor requires `replay_only: true` in the config. Serve requires
a positive disk floor and a live config.

Coverage, feed diagnostics, verdict ceilings, and failure sample summaries
are program outputs. Statistical verdicts, e-BH, bootstrap-BH concordance,
DSR, and acceptance checkpoints belong in the independent offline leaderboard
over raw logs. Every card binds acceptance section §4.4 by SHA-256
`775b2fc58ca9333ad0b2108eadc018fc3db1199fc23eff1a6eef5eef3e3dd778` and
uses the closed-trade checkpoints 50, 100, 200, 400, 800 and 1600.

`scripts/dd_sim.py CARD --paths 20000 --seed 0` reproduces the card drawdown
calibration with 1,000 trades per path. It samples continuous uniform entry prices in
a band bounded using the one-pip grid, using the gate and
signal threshold for takers and the fair-value discount and pair lock margin
for S022. It uses the highest listed taker fee for S077 and zero fees for
S022. Win probability is price plus five percentage points. Each trade starts
with a fixed $100 stake before the 0.5 throttle multiplier. Throttling starts
at the grid threshold and clears strictly below half that threshold, as in the
runtime. The script tests stops in five-point increments starting at 15%
and selects the first with a simulated stop probability at or below 10%.
The throttle threshold is half the stop rounded down to a whole percent.
S029, S099 and S022 use a 20% stop and 10% throttle. S077, S021, S024, S066,
S083 and S101 use a 25% stop and 12% throttle.

The receipt-order fixture and config live under
`crates/pm-paper-pack/tests/fixtures/`. Coverage counts discovered eligible
windows and marks a window healthy when the required feeds are simultaneously
usable. The shared heartbeat carries composite spot, venue ages, coverage
and observed gap changes. Replay uses the same guard thresholds and emits
null host telemetry in the summary so identical recordings and registrations
produce identical bytes. Shadows retain their own decision chains.

For deployment and registration, see [the strategy pack service
instructions](../deploy/paper/README.md#strategy-paper-pack). The feature-gated serve source supplies discovery, public market
observations, clock ticks and feed diagnostics.

`OKX_PUBLIC_PROXY` configures the optional egress route for the outcome
monitor and engine callers. Those callers pass the setting to `pm-feeds`.
