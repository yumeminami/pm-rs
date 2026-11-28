# Experimental paper execution

The `paper` feature runs unsigned orders against public book/trade observations.
It has no signer, authenticated request client or exchange order hash. It is a
counterfactual execution experiment, not a strategy or a calibrated PnL estimate.
A local dual_mm/WVM source snapshot supplies the separate
[paired recorded-input strategy runtime](PAIRED_PAPER_RUNBOOK.md). Its streaming
service, current effective parameters and actual fill calibration remain incomplete.
See [strategy migration](STRATEGY_PORT.md) and
[model and durability contracts](PAPER_EXECUTION.md).

## Reproduce the executable scenario

```sh
cargo build --release -p pm-engine -p pm-ctl --features pm-engine/paper --locked
python3 scripts/smoke_paper.py
```

This starts independent loopback WebSocket peers and real engine/ctl processes.
Python Decimal expectations check conservative/optimistic queues, shared volume,
FOK refusal, FAK residual cancellation, shadow-depth depletion, budget price
improvement, fees, unavailable provisional credits, feed faults and restart.
The script creates and removes its own temporary accounts. It needs no keys.

## Start a manually controlled account

Copy [example config](../examples/paper.json) and [unsigned order](../examples/paper-buy.json).
The example is a fictitious token/condition at a loopback endpoint; **all rates,
latencies and rollback probabilities are illustrative assumptions**. Supply the
actual public market endpoint, condition, token, end time and tick. For public
reads the allowlisted endpoint is
`wss://ws-subscriptions-clob.polymarket.com/ws/market`; the existing optional
numeric-loopback HTTP CONNECT proxy can be supplied as `source.proxy`.
Do not copy these synthetic fee rates as a venue schedule. Unknown fields,
including credential/signing-key fields, are rejected.

```sh
mkdir -m 700 /tmp/paper-demo
target/release/pm-engine paper-init /tmp/paper-demo/account /path/to/paper.json
target/release/pm-engine paper-serve /tmp/paper-demo/account /tmp/paper-demo/control.sock
```

In another terminal:

```sh
target/release/pm-ctl info /tmp/paper-demo/control.sock
target/release/pm-ctl resume /tmp/paper-demo/control.sock 1 resume-1 experiment-1
target/release/pm-ctl place /tmp/paper-demo/control.sock 1 place-1 /path/to/paper-buy.json
target/release/pm-ctl cancel-all /tmp/paper-demo/control.sock 1 cancel-1
target/release/pm-ctl shutdown /tmp/paper-demo/control.sock 1 shutdown-1 experiment-complete
target/release/pm-engine paper-info /tmp/paper-demo/account
```

Use the `runtime.session` returned by INFO; every service restart increments it,
pauses, cancels old simulated quotes and requires a new snapshot. A stale session
is rejected. Each order ID is retained, including risk rejections; use a new ID
for a new attempt. A successful command response can contain a **rejected** order;
inspect its `phase`/`reason` and `matching` state. Pause stops new placements;
resting quotes and settlement continue. Cancel-all pauses and waits for configured
cancellation latency; shutdown immediately closes the simulated coverage interval.

FAK/FOK take either share `size` or BUY `cash_budget`, with the other set to null.
GTD takes shares and an expiry in Unix seconds. Post-only is GTD-only. Prices and
amounts are decimal strings; balances are integer micro-units. Paper minimum size
is the shared 0.01-share placement grid, not an inferred market-specific minimum.

`paper-resolve SOCKET SESSION REQUEST_ID PAYOUT_PIPS REFERENCE` accepts 0 or 10000
after the configured market end. It determines the conditional rollback model
for late fills. It does **not** assert a real oracle result or redeem positions.
Early fills finalize after the configured delay; late fills remain provisional
until both that delay and the resolution input are present. Incoming provisional
credits cannot fund orders. Gross share BUY reservations include up to 4096 extra
cash micros for per-fill rounding, plus worst-case fees; this is deliberately a
conservative hold. Budget BUY gross spending stays within the given budget.

## Scope and operating limits

INFO includes explicit model/calibration labels, local IDs with null order hashes,
balances, order phases, a replay digest and the latest 64 executions. The complete
retained history contributes to the digest. `feed_ready` is evaluated at the
displayed recorded clock, not a publisher-completeness assertion. Offline INFO
folds records without network access or advancing time.
`coverage_gaps` counts conservative coverage resets, including initial startup
and reconnect boundaries; it is not a measured count of missing venue trades.

The owner samples elapsed time from a monotonic clock anchored to startup UTC.
Recorded times never regress. This is not exchange-clock qualification. A public
print older than order arrival cannot fill it; future timestamps over one second
or stale inputs are not used. Latencies are processed at the next consumed input
or 100 ms owner tick. No retrospective interpolation is attempted during backlog.
Equal-time arrivals retain input receive order, independently of caller order IDs.
Malformed batches are invalidated before processing due arrivals. Coverage gaps
cancel quotes, clear depth and request a fresh snapshot; downtime fills are not
invented. Tick changes cancel quotes before accepting the new tick.

Each account retains at most 512 orders and 4096 executions; no IDs are evicted.
The prototype supports one journal segment and a conservative 64 MiB append/replay
bound. Reaching a bound stops the run; use a new experiment account. It does not
roll positions/history into that new account automatically. Clock ticks and raw
frames grow the journal. Bounded full-state cloning/digesting occurs on each
transition; sustained throughput, memory and latency are **not qualified**.

The public side-as-aggressor interpretation, absent unique trade identity and
unknown queue cancellations remain model assumptions. There is no account-fill
calibration, post-November fee fit, automatic market resolution, redemption,
multi-market strategy orchestration or live placement authority in this mode.
The feature shares market-stream's pending dependency exception (18 direct / 115
total packages); the default remains 16 / 100. No package was added for paper.

```sh
bash scripts/ci_paper.sh
```

The fault build additionally uses real SIGKILL after a fill's durable commit and
before in-memory application. Recovery must book it exactly once and start paused.
