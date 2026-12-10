# WVM BTC5 shadow and replay

WVM shadow reads the public Polymarket and Binance feeds. The Rust automation
owner runs the regular WVM planner, funds and market checks, signing, durable
order preparation, and order worker. A loopback V3 venue returns simulated
acceptances and cancellations. Two loopback RPC endpoints supply paper balances
and allowances. The runner uses the repository's V3 test signer and a new
journal for every run. Market fills and P&L remain the responsibility of Paper
and Replay.

## Start a shadow session

```sh
cargo build --release --locked -p pm-engine -p pm-mock-exchange \
  --features pm-engine/auto-strategy,pm-engine/paper,pm-engine/paired-paper
python3 scripts/run_wvm_shadow.py \
  --engine target/release/pm-engine --mock target/release/pm-mock-exchange \
  --run-dir /tmp/wvm-shadow-btc5 --strategy examples/wvm-btc5-strategy.json
```

Use a new run directory. The runner defaults to five complete BTC5 windows and
$100 of virtual cash. It chooses a future opening and starts subscription and
verification before that opening. Where public feeds require a proxy, add
`--feed-proxy http://127.0.0.1:PORT` with an explicit local CONNECT proxy. The
proxy covers public market discovery, the Polymarket order book, and the Binance
WebSocket. The sandbox CLOB and RPC endpoints stay on loopback.

The owner checks the strategy hash against the automation journal and requires
a loopback CLOB binding plus loopback balance and allowance endpoints. Every
resume is scoped to the current shadow session. For a custom sandbox, generate
the strategy input with `pm-engine wvm-btc5-shadow-strategy STRATEGY.json
TOTAL_COST_MICROS` and supply it to the existing `auto-cycle-init`. The service
entry point is `serve-wvm-btc5-shadow DIR SERVICE.json STRATEGY.json`.

Use the strategy sequence and order ID in `BTC5 SHADOW PLAN` to join it to
`HOLD`, `UNSENT`, `PREPARED`, `ORDER`, and `CANCEL`. The private journal
stores decisions, exact reasons, and order evidence. `decision_to_prepared_ms`
is a local interval and `request_us` for a shadow order includes the loopback
exchange. Use the former for local execution tests and actual exchange samples
for remote latency. An order with a valid local acknowledgement can still
experience a real rejection or miss the liquidity.

The 2026-12-09 16:15 Beijing acceptance session generated 37 intents. The
loopback venue acknowledged 29 and confirmed their cancellation. The other
eight became terminal locally before submission. The debug build measured
22 ms median and 19–662 ms range from decision to durable preparation. The
closed journal replay reproduced the persisted account summary byte for byte.

## Read execution timing and request a window stop

Join the plan and preparation logs by order ID. The plan includes the strategy's own
top levels, displayed quantities and source timestamp. Subtract `book_ms` from
`decision_ms` for source age at decision. `planning_us` measures plan construction
and signer enqueue. `plan_wal_us` covers serialization and the plan journal commit.
Subtract `published_ms` from `place_started_ms` to see time spent before entering
placement, including dispatch gates or outstanding work. Preparation reports
`first_checks_us`, `signing_us`, `post_sign_to_wal_us` and `wal_wait_us`.
At durable preparation, `checked_book_ms` and the checked bid/ask describe the
last book applied by the owner. `asks_through_limit_micros` sums displayed
ask shares up to the buy limit in millionths of a share. These fields do not
observe updates still queued or the venue's book at arrival.
The queue timer starts before handoff. Older builds sampled immediately after enqueue,
so concurrent worker I/O could start slightly before their recorded wait. Local elapsed times use a monotonic
clock. The named epoch timestamps use millisecond wall time.

For the Ireland baseline, the independent archive uses the last received
book frame at or before the start of each logged millisecond. The plan-event
columns use the last same-leg depth message in that journal batch when
available. Queue time starts at local WebSocket receipt. Displayed quantities
are aggregate shares at a level. Two snapshots cannot identify an individual
resting order or its queue position.
The 17:05–17:15 Beijing sample contains 16 prepared Maker orders. The
t3.small host recorded 65.03% and 66.07% CPU steal in the ten-minute
`sar -u ALL` intervals ending at 09:10 and 09:20 UTC. Compare host steal and
the archive's market update rate alongside order timings across sessions.
[December 9 order comparison](evidence/wvm-btc5-shadow-latency-20261209.csv)

In the Ireland 19:35–19:40 Beijing trial, the owner drained up to 32
frames per paired reader pass cycle, within its existing total budget.
It prepared 426 of 485 plans. All prepared orders were Maker. Seven Taker
plans ended locally. The complete window recorded the following distributions.

| Local measurement, milliseconds | Median | P95 | Maximum |
|---|---:|---:|---:|
| Book source age at decision for a prepared order | 11 | 106 | 643 |
| Decision to durable preparation | 24 | 43 | 2025 |
| Plan construction including signer enqueue | 9.143 | 15.925 | 105.052 |
| Plan journal append and commit | 3.447 | 4.541 | 31.104 |
| Published plan to placement entry | 1 | 4 | 2007 |
| Checks before signing | 3.459 | 4.477 | 60.651 |
| Signing or cached retrieval | 0.003 | 0.008 | 0.660 |
| Post-sign checks through journal worker handoff | 3.398 | 4.263 | 26.424 |
| Prepared journal wait as logged by the trial build | 3.068 | 3.832 | 28.775 |

P95 uses the nearest rank. Order 18 accounted for the two-second dispatch
tail. The owner continued processing 277 market batches including its plan
batch plus one cycle event across that interval. The encompassing 19:30–19:40
host sample had 3.46% steal. Workload and host contention differed from the
17:05 session. The order timings end before venue transmission.

Send `SIGUSR1` to the active Shadow runner to request shutdown at the end
of the current five-minute window. For a systemd service, use `KillMode=mixed`
and `TimeoutStopSec=infinity` so the loopback exchange remains available through
reconciliation. The Rust pilot also handles SIGTERM and SIGINT. It continues
the current window and uses its normal order drain at the boundary.
The separate cancel-all and risk controls retain immediate effect.

## Use the same strategy in Paper and Replay

```sh
target/release/pm-engine paper-calibrated-init /tmp/wvm-paper OPENING.json \
  examples/wvm-btc5-strategy.json
target/release/pm-engine paper-calibrated-mm-replay /tmp/wvm-paper SETTINGS.json TAPE.json
```

Use a WVM opening and BTC5 snapshots. Paper saves the effective strategy in its
opening and reports the same canonical SHA-256 as the shadow journal. The
strategy supplies fair-value and price thresholds, size, window caps, and the
total share cap. Keep the total dollars and the settlement guard in the account
settings. For comparable tests, set the same account and guard values in both
runs and start from the same holdings. The Paper settings retain their existing
model cadence and fill timing. For a live stream use `paper-calibrated-serve`
with a fresh journal and equivalent settings. To test another strategy version,
initialize a new trial journal with the revised JSON.

## Measure the book lead

```sh
python3 scripts/calibrate_polymarket_book_lead.py TRAIN.jsonl.gz
python3 scripts/calibrate_polymarket_book_lead.py HOLDOUT.jsonl.gz \
  --reference-book-lead-ns 150065170
```

The tool compares quote depletion with trade notifications within the same
recording epoch, token, side, price, and quantity. A match must be unique in both
directions within the configured search window. Positive values mean the
recorder observed depletion first. The result reports the match fraction,
receipt-time and exchange-time distributions, and coverage of a fixed cutoff
on a held-out segment. Exact-size matches are a proxy for attributable
depletions. Batched and ambiguous events remain outside the estimate.

On the 2026-12-09 15:30–15:40 Beijing archive, 407 of 1,244 BTC5 trade messages
matched. The receipt-time median was 3.65 ms and P95 was 150.07 ms. On
15:40–15:50, 385 of 1,205 matched. The median was 4.77 ms and P95 was 76.66 ms.
The cutoff chosen on the first segment covered 383 of the 385 held-out
matches. The cutoff is a candidate for matching the two public feeds.
Polymarket order arrival and queue allocation require separate evidence.

See [evidence replay](STRATEGY_PORT.md#evidence-driven-execution-candidate) for
the queue and partial-fill model. The current measurement is applied to the
offline comparison report. Paper's production arrival delay and fill model
keep their existing defaults.

### December 10 planner latency check

The three Ireland sessions starting at 02:05, 02:50 and 03:35 Beijing time
each covered eight BTC5 windows. At commit `0d2a441`, decision to durable
Prepared had P95s of 168, 234 and 229 ms. Matching the decision timestamp to
its enclosing ten-minute host `sar -u` interval gave the following results.

| Host CPU steal | Prepared orders | Decision to Prepared P95 |
|---|---:|---:|
| Below 15% | 1,374 | 61 ms |
| Above 50% | 1,160 | 236 ms |

Those groups also experienced different market traffic and resident order
counts. The correlation measures the operating conditions and does not
allocate individual orders' delay to the hypervisor.

For the code comparison, replay the second session's closed journal with
`auto-resimulate`. In a benchmark build of that revision, time `plan_automation_cached` for
each record containing a Place operation, including the predecessor digest.
Keep the replay's full decision and account digest equality checks. Pin both
release builds to the same core and reverse their run order for the second
pass. This measures planner time for 1,034 records. A record may plan several
orders. WAL, dispatch, and exchange time fall outside that interval.

| Build | First comparison P50 / P95 | Reverse-order comparison P50 / P95 |
|---|---:|---:|
| Original | 6.11 / 12.11 ms | 4.54 / 11.93 ms |
| Reuse same-read funding calculations and defer order formatting | 2.83 / 5.68 ms | 2.82 / 5.70 ms |

All four runs passed record equality and produced byte-identical final
account summaries. The installed host still needs its own end-to-end latency
measurement under sustained load.

The 08:55–09:00 Beijing loopback Shadow pilot on the Ireland host produced
660 planned orders and 644 durable preparations. Decision to Prepared measured
21 ms at P50, 34 ms at P95, 151 ms at P99 and 389 ms at maximum. The mock
venue received 566 orders and the local send gate withheld 78 after Prepared.
The service drained at the requested window boundary with zero open orders and
zero holds. The standard full-run audit still marks the scheduled window count
incomplete because the runner was armed for five windows and drained after one.

Host CPU steal averaged 2.3% across the 300 one-second window samples. Of the
20 Prepared orders over 50 ms, 13 spent the largest measured interval between
plan publication and placement entry. For order 605, 371 ms elapsed between the
post-sign timestamp and journal handoff, followed by a 2.9 ms journal wait.
The pilot covers one low-average-steal window. The three-group sustained-load
gate remains open.

### Plan publication to placement entry

The Shadow audit joins PLAN and PREPARED by order ID and reports
`published_to_place_ms`. Each sample runs from durable plan publication
through entry to local placement. The audit groups samples by the age of the
logged source book at publication. A source age over 250 ms already exceeds
the WVM dispatch limit. Even with a younger source book, dispatch still
checks reception time, executable depth, the current signal and account gates.
Only orders reaching Prepared have a placement entry measurement in this log.

In the 08:55 pilot, plans 45 and 51 saw 804 ms and 342 ms old source books
at publication and waited 167 ms and 202 ms respectively for placement.
Plans 427, 518, 537 and 581 saw source ages of 23–61 ms at publication and
had order-response journal records before preparation.

A ready placement can now precede a routine lookup once at a polling
deadline. The next available due turn returns to polling. The owner consumes
an HTTP response that arrived during feed processing before dispatch in the
same turn. Its existing order gates still run before preparation and posting.
Order POST and DELETE completions no longer reset the periodic lookup timer.

| Ireland Shadow, Beijing time | Prepared | Publication to entry P50 / P95 / P99 / max | Source age ≤250 ms, P99 / max | Decision to Prepared P95 / P99 |
|---|---:|---:|---:|---:|
| 08:55–09:00, prior scheduler | 644 | 1 / 11 / 79 / 202 ms | 22 / 130 ms (637 orders) | 34 / 151 ms |
| 09:20–09:25, revised scheduler | 534 | 1 / 11 / 18 / 134 ms | 18 / 41 ms (533 orders) | 34 / 62 ms |

The new pilot's longest wait was order 523. Its source book was 804 ms old
at publication. Seven prior-window preparations and one new-window preparation
had source age above 250 ms at publication. These are different market windows.
The single-window comparison cannot attribute the full P99 change to scheduling.
Of 534 durable preparations, 462 reached the mock venue and 72 were withheld.
The boundary shutdown confirmed zero open orders and zero holds. The full
scheduled-window count gate remains open. The unchanged eight-window journal
passed decision resimulation and final account byte equality with the prior build.

### Shared BTC5 depth in Shadow and live

The optional `manager_book_socket` in strategy sources selects the local Rust
Manager as the Polymarket depth provider for WVM. Shadow accepts
`--manager-book-socket /absolute/path/to/feed.sock`. This requires paired
BTC5 books and a Manager supporting `wvm_pair` and `wvm_head`. With the
option omitted the engine uses its existing direct market WebSocket.
Discovery and the Binance reference keep their existing inputs.

The Manager folds one subscription per market for its Paper and execution
clients. The execution reader mirrors complete, ordered Up/Down snapshots
with the venue time and original ingress time for each leg. Its cursor
identifies the market instance, upstream connection and last depth change.
At the HTTP write gate a separate Unix connection verifies that the Manager
has consumed its ingress watermark and that the depth cursor is still current.
A new depth while the client catches up can withhold an otherwise eligible
order. Disconnects and failed checks hold placements. Compare the withheld
and expired plan rates, sampled book age and dispatch tails along with total
CPU before enabling a live account.

### Timing the WVM placement path

Join each Shadow `PLAN` and `PREPARED` by order ID within a single run.
`decision_to_prepared_ms` ends when the owner accepts the durable journal proof
and applies the order. HTTP submission and venue acknowledgements follow this point.
The audit command below reports the distribution for every measured stage, and
identifies the largest stage **on each individual order** in the slowest 5%.
It also reports plans that expired before preparation separately.

```sh
python3 scripts/audit_wvm_shadow_dispatch.py shadow.log
```

| Span | Included measurements |
|---|---|
| Decision timestamp to plan publication | `planning_us` covers the account snapshot, input ingestion, policy and validation. V1 also times both inline digests. V2 reports audit setup separately. `plan_wal_us` covers worker recheck, journal preparation, append and any synchronous plan commit. |
| Publication to placement entry | Difference between `place_started_ms` and `published_ms`. Includes elapsed scheduling time. |
| Placement before signature | `first_checks_us` covers admission, account, market and reservation checks. |
| Signature | `signing_us` and `presign_hit` distinguish lookup from fresh signing. |
| Signature to submission to the journal worker | `post_sign_checks_us`, `final_gate_us`, `record_setup_us` cover repeat checks, final placement check, and preparing the journal records and transport context. |
| Asynchronous order commit | `wal_wait_us` contains `wal_queue_us`, `wal_io_us` (write and data sync), and `wal_pickup_us` (worker completion to owner pickup). `durable_apply_us` then measures owner-side proof acceptance and order-state application. `wal_market_plans` counts market decisions computed before the owner collects the order commit. |

While an order sync is outstanding, the WVM owner can answer INFO from the
committed account and calculate candidate quotes using the newest complete paired
depth and Binance updates. It reads these feeds with an independent cursor. Only
the bounded signature cache receives speculative place candidates. The normal
strategy loop owns the input cursor and commits all official decisions, including
cancellations. Each actual order must match the full signing input and pass the
normal dispatch checks. A valid operator CancelAll can revoke the pending POST.

The original writer must accept the order's durable proof before POST. A failed
sync releases no send permit. The owner reports `plan_sync_deferred=true` when a V2 proposal shares the next durable round. Compare
`wal_pickup_us` and end-to-end latency because a preview in progress can delay
collection of a completed sync.

The inner spans use a monotonic clock. They include time when the thread is
descheduled. Percentiles of individual spans do not add to an end-to-end percentile.
The time spent printing the human-readable line is outside the measurement.

### Position changes and deferred WVM plan audits

The WVM account owner records the Up and Down position revisions used to size
each candidate. A confirmed fill or reversal on either token invalidates the
unsigned candidate. Its reservation is released, and the owner evaluates the
lanes again with the current inventory, cash, working orders and depth. A signed
or possibly submitted order keeps its reservation until reconciliation. Raw user
stream hints can withhold a pending socket write while the owner checks the order.

Full before/after account hashes run on a bounded background worker. The
compact journal retains the event and exact order decisions. Recovery independently
recomputes decisions and verifies the hashes that reached disk. A proposal and
qualified clock checks can share the order's durable Prepared write. Only a
durable Prepared can authorize a POST. Earlier engines cannot read version 2 plans. Keep a compatible reader for
recovery of any session that has produced these records.

The PLAN log splits `audit_setup_us` into the elapsed time to copy the audit
snapshot (`audit_snapshot_us`) and to collect completed audit results
(`audit_collect_us`). `audit_backlog` is the number outstanding before
collection. At four outstanding jobs the owner can wait for capacity.
These spans include thread descheduling.

Compare decision deadlines on the same closed Shadow session with
`scripts/audit_wvm_shadow_dispatch.py shadow.log --decision-deadlines-ms 5 10 15 20 25 30 50 75 100`.
The decision cutoff uses publication minus decision time. The end-to-end
column measures first write minus decision time. An observation exactly on
the deadline passes. Missing write instrumentation produces null write counts.
The sweep holds recorded orders fixed and does not simulate replacement orders.

Use the following timings when assessing the change.

- Join `PLAN` and `PREPARED` by order ID to measure decision to publication and
  durable preparation. A new candidate receives a new ID and decision time.
- Use `WRITE_ATTEMPT.decision_to_write_ms` for candidates that passed the final
  local write gate. `book_receipt_to_write_ms` starts at the recorded opportunity
  receipt when available. A replacement can retain that origin across replanning.
- Count unsigned abandonments and prepared local withholds separately. Compare
  distinct mock POST hashes with write attempts. Report CLOB arrival, fills and
  realized P&L separately when measured on a real venue.

On the same saved BTC5 inputs, 290 of 293 placement events produced the same
order decisions under both algorithms. For these 290 paired observations, local
planning CPU-path elapsed time at p50/p95 was 2.767/6.022 ms for the inline
digests and 0.700/3.599 ms for compact planning with audit snapshot setup.
The alternating-order benchmark excludes disk sync, background audit completion
and transport. Three different decisions were excluded from this timing comparison.

The following December 10 Ireland Shadow windows used current BTC5 market data
and a loopback mock exchange. Times are Beijing time. Each latency cell shows
p50 / p95 / p99 in milliseconds. Publication and Prepared use the Prepared
cohort. Write uses orders that passed the final write gate.

| Start | Build | Prepared | Decision to publish | Decision to Prepared | Decision to first write | Book receipt to first write |
|---|---|---:|---|---|---|---|
| 15:10 | Historical V1 | 285 | 53 / 78 / 143 | 75 / 155 / 206 | Unavailable | Unavailable |
| 16:00 | Compact V2 | 380 | 3 / 8 / 18 | 16 / 31 / 60 | 16 / 27 / 89 | 20 / 40 / 153 |
| 16:10 | V2 with grouped clock checks | 541 | 3 / 8 / 71 | 10 / 72 / 114 | 11 / 75 / 162 | 14 / 79 / 165 |

In the two V2 sessions the mock received 148 and 175 unique orders. The
remaining 232 and 366 prepared orders were withheld locally. Both sessions
drained at the requested window boundary with zero open orders and zero holds.
Neither window observed a position invalidation. The late eight-share fill is
covered separately by the engine regression test. The number of write attempts
within 5 ms was 0/148 and 1/175. In the final window the earlier and later
clock-check stage medians fell to 0.305 and 0.217 ms from 3.806 and 3.242 ms.
Among the slowest 31 preparations, the largest measured stage was decision to
publication in 15 cases and the order journal wait in 13. These comparisons
span different market windows and host loads. The final Prepared p95 exceeded
the existing 50 ms threshold. Both sessions requested a drain after one of the
runner's five scheduled windows. Normal recovery and independent strategy replay
produced byte-identical final account summaries for both journals.

### Maker recheck after 20 milliseconds

In both WVM Shadow and the live BTC5 pilot, dispatch checks the age of each
selected unsigned Maker against its original decision time. An age over
20 ms triggers one additional strategy evaluation before order preparation.
The owner consumes pending Binance and paired-depth updates and values the
market at the current clock. Only the same eligible order ID can continue
with its original price, size and expiry. Cancellation still has priority.
The usual position, cash, depth, clock, durably prepared order and final
write gates also apply. A later attempt checks age again. Takers retain
their existing execution path.

Join `MAKER_RECHECK` to the order ID. The log reports the age when the
extra check began and whether the refreshed strategy still selected it.
An eligible result can still be withheld by a subsequent send check.

### Recovering a guarded POST after a transport error

For a locally prepared WVM order the HTTP driver and the error handler
share one first-write decision. A transport error before the first attempted
HTTP write seals the request against subsequent writes. The account owner
then journals a local withdrawal bound to the order and its Prepared receipt
before releasing the reservation. A write attempt is recorded even when its
wall-clock timestamp is unavailable. Once a write has been attempted, a
lost response keeps the reservation until reconciliation by order hash. A
crash before the local withdrawal is committed also keeps the reservation.

In the 16:40 Beijing Shadow window on December 10, order 316 reserved $1.53.
The old journal recorded a transport-class POST result with an empty response
and no durable pre-write withdrawal. The mock's complete snapshot held 62
orders, matching all 62 successful POST receipts, and excluded order 316.
The original journal continues to replay its Unknown order. An empty open-order
list or a subsequent 404 alone cannot resolve an ambiguous live POST.

### December 10 decision deadline sweep

The 16:00, 16:10 and 16:25 Beijing BTC5 windows recorded 1,358 plans
and 389 local write attempts to a loopback mock. The last window was a
forward observation with the extra audit spans and Linux scheduler sampling.
All deadlines were scored against the same unchanged paths. Only the local
write and publication counts are measured for each proposed cutoff.

| Publication cutoff (ms) | Plans exceeding cutoff | Previously written orders excluded | Previously written orders still inside cutoff |
|---:|---:|---:|---:|
| 5 | 287 | 49 | 340 |
| 10 | 143 | 26 | 363 |
| 15 | 127 | 23 | 366 |
| 20 | 122 | 21 | 368 |
| 25 | 116 | 20 | 369 |
| 30 | 116 | 20 | 369 |
| 40 | 115 | 19 | 370 |
| 50 | 113 | 19 | 370 |
| 60 | 109 | 18 | 371 |
| 75 | 38 | 1 | 388 |
| 100 | 17 | 0 | 389 |
| 250 | 1 | 0 | 389 |

All 21 writes excluded by a 20 ms decision cutoff were Makers. In the
independent recorder, all 21 were at or above the bid and below the ask at
decision plus 5 ms. At the recorded first-write time, 19 still satisfied
those conditions and two were behind the bid. Reconstruction uses the
traded leg, the start of the logged millisecond, prior contiguous frames,
consistent best levels and local/source book age up to 250 ms. Queue rank,
actual fills, foregone profit and reactions to a suppressed order are
unobserved. The three windows had one Taker write.

In the 16:25 session, 62 plans took at least 70 ms to publish. Host steal
during the plan-producing interval was 61.6% across both vCPUs. The service
cgroup had unlimited CPU quota and zero additional throttled time. Main-thread
scheduler accounting recorded 39.63 seconds of CPU runtime and 73.54 seconds
of run-queue wait over the approximately 262-second interval. Order 251
took 85 ms to publish. The main thread accumulated about 3.5 ms of CPU
runtime even in the wider sampling bracket. For order 262 the total was
164 ms, with 161 ms in audit collection at backlog four. Collection time
includes waiting for the auditor and time descheduled. Scheduler samples
were nominally 50 ms apart and the maximum observed gap was 275 ms.
This evidence applies to this host and does not attribute each historical
stall to a single cause. The mock drained with zero open orders and holds.
The final window's decision-to-Prepared p95 was 226 ms.

### Replaying Taker arrival latency

Export every Taker plan, including withheld and expired plans, from a closed
Shadow run. The exporter checks its price, quantity, side and decision time
against the recorded strategy decision and takes the leg's fair value from
that decision. Use the market's final Gamma outcome only for settlement P&L.

```sh
python3 scripts/export_wvm_taker_signals.py shadow.log run/journal > plans.json
python3 scripts/replay_wvm_taker_latency.py --plans plans.json --markets markets.json \
  --fee-ppm 50000 --csv fills.csv --delays 5 25 50 100 250 750 -- book-*.gz
```

Supply the fee rate used in that run. Key `markets.json` by window opening epoch;
each entry contains `condition`, outcome-token mapping `tokens`, and `winner`
(`Up`, `Down`, or null). Begin the recorder archive before the first window's
opening subscription. By default each delay starts at the last local receipt in the
input batch that produced the signal. For plans without a supported receipt, use
`--anchor decision` to measure from the recorded decision time separately.
The delay is total time to the hypothetical venue arrival. To test a send delay,
add the assumed outbound transit time. The recorder and engine must share a clock.

Prices, target quantities and decision-time fair values stay fixed across delays.
The replay walks only recorded asks at or below the order limit, counts partial
depth and applies the strategy's price-dependent Taker fee at every level.
A disconnect or recording gap invalidates the book until a new snapshot.
The traded leg's venue and receipt timestamps must both be within 250 ms of
the cutoff, and the reconstructed best levels must agree with advertised levels.
CSV rows mark missing observations. CLI totals use the same observable plans
at every requested delay. Each plan is an independent opportunity; portfolio
feedback, additional liquidity competition, and actual executions require
separate evidence.

### Restarting the Rust live owner

On a clean WVM pilot shutdown the owner drains the plan auditor and writes a
private account checkpoint under `JOURNAL/backup/wvm-account-v1.cbor`. It skips
publication while there are active orders, pending network or WAL operations,
a journal placement hold, or an incomplete replay boundary. An existing,
stopped WVM journal can be checkpointed once with
`pm-engine live-checkpoint JOURNAL` using the executable that will reopen it.

The owner still locks and verifies the full segment chain. It matches the
executable, the journal prefix and the CBOR bytes to the SHA-256 commitment
recorded in that journal. It then restores the account and retired evidence
index and applies every later record normally. It obtains new session resources
on startup. `pm-engine auto-resimulate JOURNAL` always rechecks every recorded
plan from the opening balance. A missing, damaged or incompatible cache triggers
the same full-history startup used before checkpoints.

The first startup of a historical journal and the first startup after a binary
change can still take a full replay. A crash before the first clean shutdown
has the same cost. The new kind-13 checkpoint commitment requires a reader that
recognizes it, even when the cache is removed. Use a checkpoint-aware reader for
any journal that has published a commitment. Preserve the original journal for
offline comparisons when testing a release on a copy.
