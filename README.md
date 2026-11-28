# pm-rs

Private Rust rebuild of the Polymarket trading system.

The integration branch now contains an executable order lifecycle. It supports
the independent **loopback mock only**: initialize an account, prepare and sign
an order, commit before sending, cancel, query by hash, and reconstruct cash,
inventory and reservations after a crash. It is not ready for live funds.

Run the independent-process crash scenarios:

```sh
scripts/demo_crash.sh
```

For interactive inspection, start the mock in another terminal (its first stdout
line is the allocated address), then replace `127.0.0.1:PORT` below:

```sh
cargo build -p pm-engine -p pm-mock-exchange --locked
target/debug/pm-mock-exchange --bind 127.0.0.1:0 --state /tmp/pm-venue-state --log /tmp/pm-venue-log --init

target/debug/pm-engine init /tmp/pm-engine-journal 10000000 1234
target/debug/pm-engine place /tmp/pm-engine-journal 127.0.0.1:PORT examples/loopback-buy.json
target/debug/pm-engine recover /tmp/pm-engine-journal 127.0.0.1:PORT
target/debug/pm-engine cancel /tmp/pm-engine-journal 127.0.0.1:PORT 1
target/debug/pm-engine info /tmp/pm-engine-journal
```

Amounts are micro-units: `10000000` is 10 collateral units. This single-instrument
model uses a 0.01 tick and executes mock fills at the limit price. `info` makes
no network request; it replays the journal and durably completes an interrupted
response classification if needed. Initialization refuses existing state.
`recover` never re-signs or re-POSTs an order. Four inconclusive queries can leave
an order in `UnknownHeld`, with its funds reserved. An explicit
`release DIR ID REASON` records an operator decision; it does not cancel at the venue.

Current live blockers: TLS and credential handling, POLY_1271 signing, actual
fill amounts and fees, settlement reversals, heartbeat/kill controls, feeds and
strategy orchestration, and operational soak tests. The mock uses public test
keys and is not evidence of live exchange compatibility.

The settlement ledger and `pm-venue` trade-page parser are now implemented as
separate components. They distinguish provisional exposure from spendable
assets, retain exact execution IDs, and select an order's own maker allocation.
They are not yet wired into the executable's money path; the loopback model
above still uses format-1 accounting. Missing charged fees remain unresolved.

Implementation contracts and limits: [ENGINE_SLICE.md](docs/ENGINE_SLICE.md).

- Authoritative plan: [docs/RUST_REBUILD_PLAN.md](docs/RUST_REBUILD_PLAN.md) (v6.1).
- Final plan review: [docs/reviews/plan_review_r6_final.md](docs/reviews/plan_review_r6_final.md).
- The Python reference implementation stays in the separate repository
  `yumeminami/polymarket`.
