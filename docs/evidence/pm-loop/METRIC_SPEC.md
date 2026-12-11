# METRIC_SPEC - paper acceptance of the minimal pm-rs execution loop (PROPOSAL for Dali's approval)

Author: Sage · Research. Run 20261211T041929Z (2026-12-11 12:19 CST). Baseline numbers come from BASELINE_NOTE.md (live dual_mm + dangerous-replica, 2026-12-02 17:58 -> 12-03 09:30 CST). Status: APPROVED by Dali 2026-12-11 (anchors [J] as drafted). Binding once this file SHA is recorded before any loop paper data is read. Paper/shadow only; no live. Fill counts alone are never acceptance evidence.
Thresholds marked [J] are judgement anchors proposed by me, not statistically derived; those marked [B] are baseline values.

## 1. Data the loop MUST log (otherwise the metrics below cannot be computed and the verdict is INCONCLUSIVE)
1. **Quote log** (one row per submit, cancel request, cancel ack, reject, fill): order_id, token_id, market slug, window t0, side, price, size, strategy/version SHA, and ns timestamps T1..T4 (below) for submit; ack/reject with reason (the baseline had NO token, order_id, ack or reject data: 10% of quotes had ambiguous token, crossing rejects invisible).
2. **Book log**: for every quoted token, **event-level** L1 (best bid/ask + sizes) on every book/price_change event with exchange timestamp and local receive ns. Minimum acceptable if event-level is impossible: L1 snapshot cadence <= 500 ms with receive ns. Reason: with snapshot cadence c the nearest snapshot to t+h is up to c/2 away. At 5 s (baseline) only 36-46% of fills had one within +-1 s. Required coverage test (section 4): >= 95% of fills have a snapshot within +-250 ms of t+1s, t+3s and t+5s. A cadence of 1 s makes 3 s and 5 s markouts valid (error <= 0.5 s) but 1 s markout only coarse (label it so); only event-level or <=250 ms cadence makes the 1 s markout "real".
3. Binance spot (index) tick log with receive ns (needed for FV reconstruction and T1).
4. Decision log: FV, target bid/ask, requote decisions suppressed by throttle, stale-feed state.

## 2. Metric definitions (exact)
Unit: price units (1.00 = $1/share; 0.01 = 1c). All BUY/SELL signs: BUY markout = FV(t+h) - fill price; SELL = fill price - FV(t+h).
* **Phase**: first240 = window t0 + [0,240 s); last60 = [240 s, 300 s]. Quote phase uses submit time; fill phase uses fill time. Assets and maker/taker reported separately; BTC and ETH never pooled for a pass without per-asset display.
* **FV proxy (primary)**: mid of the same token's best bid/ask from the loop's own book log at t+h, nearest snapshot within +-250 ms (no look-ahead beyond t+h+250 ms). Secondary: pm-rs WVM fair value as logged at decision time (only if logged; MISSING in the baseline). Baseline comparability: baseline used 5 s books - baseline numbers are comparable only after re-scoring the loop's markouts on a 5 s-subsampled book (rule below), because finer books change the number.
* **M-h markout** for h in {1 s, 3 s, 5 s}; **3 s is primary**; M-settle = (1 if outcome won else 0) - price.
* **Fill rate by distance**: distance d = (best bid of the same token at the last book event strictly before submit - price) / tick for BUY (mirror for SELL). Buckets: inside (d<0), at touch (d=0), 1c, 2c, 3-5c, >5c. Fill rate (count) = quotes with filled_size>0 / quotes; fill rate (size) = filled size / quoted size; quote-to-trade = quotes / fill events. Quote = accepted submit (rejects and crossing rejects counted separately, as REJECT RATE). Fill attribution to a quote uses order_id (no inference).
* **Latency T1-T4** (ns timestamps; each reported p50/p95/p99 over decisions, per stage and tick-to-ack): T1 = market tick (book WS frame or Binance tick) received by the process; T2 = FV/target quote computed; T3 = order signed; T4 = CLOB ack (or reject) received. Stage latencies: T2-T1, T3-T2, T4-T3, tick-to-ack = T4-T1. Brief targets (BRIEF.md): internal (T3-T1) 5-15 ms; tick-to-ack < 40 ms. Existing measurements found: **only** "shadow decision-to-persist p95 194 ms vs 50 ms target" quoted in BRIEF.md (raw log not found - MISSING; decision-to-persist is not T1-T4). Other timing evidence in the baseline data: Ireland fill-event time minus public-activity second: median +0.29 s, p5 -1.07 s, p95 +7.59 s (n=196, Lumen) - fill-feed delay, 1 s resolution, not a latency stage. Quote lifetime (submit -> cancel request) median 1.2 s dual_mm / 2.6 s dangerous. T1-T4 baseline = MISSING.
* **Ledger drift** and 5 s-disconnect self-heal: per BRIEF.md (0 drift across 200+ rollovers) - these are engineering gates, not covered by this baseline.

## 3. Baseline anchors [B] (5 s books, live dual_mm + dangerous, 38 windows)
| cell | baseline | 95% CI |
|---|---|---|
| 3 s markout mean, first240 | -0.0257 (median -0.0150), n=187, 38 windows | [-0.0394, -0.0121] |
| 3 s markout mean, last60 | NOT ESTIMABLE (n=9 fills, 5 scored, 3 windows) | |
| 3 s markout mean, dual_mm only (all phases) | -0.0111, n=117, 29 windows | [-0.0269, +0.0034] |
| settlement markout mean (all) | -0.0488 (median -0.100) | [-0.0964, -0.0071] |
| fill rate at touch (d=0), all strategies, V2 | 32.3% (40/124) | [23.3%, 41.3%] |
| fill rate at touch, dual_mm first240 | 22.0% (18/82) | [13.9%, 31.2%] |
| fill rate at 1c / 2c / 3-5c / >5c, dual_mm first240 | 15.1% / 9.0% / 5.6% / 4.7% | see BASELINE_NOTE T1d |
| fill rate per quote, all, first240 / last60 | 13.0% / 15.2% (n=33, 5 filled: UNDERPOWERED) | [9.8%, 17.2%] / [3.2%, 27.3%] |
| quotes per fill event, dual_mm first240 | 9.9 | |

## 4. Minimum sample and coverage (gates before any verdict other than INCONCLUSIVE)
Rationale for n: baseline 3 s markout CI half-width is about 0.0137 at 187 fills / 38 windows (SE about 0.007). Scaling with 1/sqrt(n) (an extrapolation, not a power calculation), half-width <= 0.010 needs about 2x: **>= 400 fills and >= 80 windows per phase cell**.
| cell | minimum for a verdict | else |
|---|---|---|
| first240, 3 s markout (per asset claimed) | >= 400 maker fills, >= 80 windows, scored share >= 95% | INCONCLUSIVE |
| last60, 3 s markout | >= 150 fills and >= 50 windows (baseline had 9/3, i.e. unusable) | INCONCLUSIVE; the loop is then NOT approved to quote in the last 60 s (restrict it to first240) |
| fill rate per distance bucket | >= 200 quotes and >= 30 filled quotes in the bucket, >= 40 windows | bucket reported, not gated |
| fill rate at touch | >= 300 touch quotes, >= 60 filled | INCONCLUSIVE |
| book coverage | >= 95% of fills have a snapshot within +-250 ms of t+1s, t+3s and t+5s (event-level or <=500 ms cadence); the 1 s metric is gated only if cadence <=250 ms/event-level | 1 s markout reported as COARSE; 3 s gated only if >=95% within +-500 ms |
| attribution | 100% of fills tied to an order_id and token; <=2% quotes with unknown token | else FAIL data-integrity |
| time | >= 3 distinct CST days and both US-open and Asian-hours windows | INCONCLUSIVE |

## 5. Acceptance thresholds (pre-registered; one-sided, 95% cluster-bootstrap by window; Holm over the 4 primary tests)
Primary tests (P1-P4); everything else is descriptive.
* **P1 (no-regression, first240, 3 s markout, maker fills)**: lower 95% bound of the loop's mean >= -0.031 [J] (= baseline mean -0.0257 minus 0.005 tolerance, i.e. we must not be measurably worse than before). Note the baseline was 5 s-book scored: the loop's markouts are also reported on a 5 s-subsampled book (take only the log snapshot nearest each 5 s boundary), and P1 is evaluated on the subsampled series for comparability; the full-resolution series is reported alongside.
* **P2 (improvement target, first240, 3 s markout)**: loop mean >= -0.010 with lower 95% bound >= -0.020 [J] (recovers at least ~60% of the gap to zero; maker fee 0 so mean markout >= 0 is break-even before rebates). FAIL on P1 = REJECT; PASS P1 but not P2 = PARTIAL; both = PASS for this metric.
* **P3 (last60 3 s markout)**: only if the n gate is met: lower 95% bound >= -0.020 [J]. Not met -> the loop must not quote in last60.
* **P4 (fill rate at touch, first240)**: loop point estimate >= baseline 22.0% (dual_mm first240 at touch [B]) AND lower 95% bound >= 15% [J] (below the baseline CI mid), with M-3s at touch not worse than the loop's overall M-3s by more than 0.005 (a higher fill rate must not be bought with adverse fills).
* Guards (any failure = REJECT regardless of P1-P4): reject rate of crossing/stale quotes <= 1% of submits [J] (baseline: 5 crossing rejects in 78 plans on 12-09, not in this data); settlement markout mean lower 95% bound not below baseline -0.0964 [B]; quotes per fill event <= baseline 9.9 for dual_mm-like quoting [B]; zero fills attributed to unknown tokens beyond the 2% limit; latency: T4-T1 p95 <= 40 ms and (T3-T1) p95 <= 15 ms (BRIEF targets) - FAIL means ENGINEERING FAIL even if markouts pass.
* Fill realism: paper maker fills must come from a fill model fixed before the run (queue position + public taker print crossing the price; no mid or intended-price fills). Calibration check: the paper fill-rate-by-distance curve on a replay of the 12-02/03 quotes must fall inside the baseline CIs of BASELINE_NOTE T1a-d; no paper quote data exists to run this today (MISSING).
* Taker fills (FAK, FV > ask + fee + edge) are judged separately: taker fee = shares x rate x p x (1-p) (BTC 0.05, ETH 0.01 from the Gamma schedule - to be re-checked per BRIEF); markout must be net of fee and spread; baseline has only 1 taker fill (no baseline).

## 6. Pre-registered evaluation plan
1. Freeze before data: loop git SHA, config, fill model, this spec's SHA256, the FV proxy, the snapshot rule, analysis scripts (scripts/build_baseline.py adapted by Sage; no change after unblinding).
2. Time split: the first 30% of loop paper windows (by t0, minimum 2 CST days) are development; config freeze at the cut by commit SHA; a 1-window purge (5 min) then the remaining 70% is the HOLDOUT and is the only data used for P1-P4. Peeking at holdout metrics before the freeze = invalid run. Optionally a second holdout on a later day before any live proposal.
3. Estimation: cluster bootstrap by window_start (BTC and ETH of the same window in one cluster), 5,000 resamples, seed 0, percentile CIs; medians reported with 1,000 resamples; Holm correction across P1-P4 at family alpha 0.05 (one-sided).
4. Reporting: n, scored share, windows, coverage under +-250 ms rule, mean/median + CI, per phase x asset x maker/taker, plus size-weighted mean; failure samples (unscorable fills with reasons); negative results included. Run on both event-level and 5 s-subsampled books.
5. Verdict: PASS / PARTIAL / REJECT / INCONCLUSIVE per metric; PASS overall needs P1, P2, P4 PASS, guards OK, and P3 PASS or the loop explicitly excluded from last60. Even PASS means "paper acceptance" only: live proposals still need the R33 desk rules (>=5 pp edge after live fees, shrunk probability, >=50 paper trades, owner per-trade confirmation) and the owner's decision.
6. Not covered here: 12-09/12-10 live behaviour (MISSING), ETH (6 baseline fills: no ETH baseline - ETH gated separately with its own baseline from the loop's shadow run), longer-resting quotes (baseline quotes live ~1.2-2.6 s).

## 7. Open items for Dali
* Approve/modify thresholds marked [J]; they are anchors, not derived.
* Ask Forge to confirm the loop can emit the section-1 logs (event-level L1 with exchange ts + local ns; per-stage T1-T4; order_id, token).
* To fill MISSING: Ireland/Mac copy of the 12-09/12-10 order events (with order_id, token, ack), the pm-rs shadow decision-to-persist log, and the nautilus-paper quote tables. I could not reach Ireland/the Mac from the box (ssh timeouts); no workaround attempted.
