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
model uses a 0.01 tick. New accounts use format 2: order queries update matched
quantity, while execution evidence supplies actual money and fees. A canceled
or fully matched order retains its unaccounted fill hold until that evidence is
recorded. Existing format-1 journals keep their original limit-price fold.
`info` makes
no network request; it replays the journal and durably completes an interrupted
response classification if needed. Initialization refuses existing state.
`recover` never re-signs or re-POSTs an order. Four inconclusive queries can leave
an order in `UnknownHeld`, with its funds reserved. An explicit
`release DIR ID REASON` records an operator decision; it does not cancel at the venue.

`execution DIR FILE.json` imports one **trusted offline** normalized observation:

```json
{
  "id": 1,
  "order_hash": "<exact 0x hash from info>",
  "trade_id": "fixture-trade-1",
  "token": "1234",
  "side": "BUY",
  "collateral_micros": 2200000,
  "quantity_micros": 5000000,
  "cash_fee_micros": 0,
  "share_fee_micros": 0,
  "status": "final",
  "source": "direct",
  "evidence_id": "fixture-receipt-1"
}
```

All amount/fee fields are required; a missing fee never means zero. The file
asserts its source and is not itself authenticated venue evidence. Status is
`provisional`, `final` or `reversed`; source is `direct` or `stream`. Raw bytes
and a derived decision are committed before money changes. Duplicate execution
IDs do not book twice; changing their economics or finality raises a durable
alarm. A reversed fill restores its amounts and fees, requires order lookup,
and cannot silently recreate a resting order.

Cash/inventory summaries include provisional exposure; available balances exclude
provisional incoming assets and all remaining order holds. Intent inputs accept
optional `cash_fee_cap` and `share_fee_cap` in micro-units, defaulting to zero.
BUY cash fees and SELL share fees add to the pre-send reservation. Actual fees
above either cap are recorded and block new placements. The process tests cover
price improvement, both fee assets, pending credits and reversal/restart paths.

Current live blockers: authenticated retrieval of actual fill/fee/finality
evidence, TLS and credentials, POLY_1271 signing, heartbeat/kill controls, feeds,
strategy orchestration, and operational soak tests. The `pm-venue` trade-page
parser identifies gross fills and maker allocations; it cannot establish actual
charged fees by itself. The executable still accepts only loopback addresses and
uses a public test key; it is not evidence of live exchange compatibility.

Implementation contracts and limits: [ENGINE_SLICE.md](docs/ENGINE_SLICE.md).

- Authoritative plan: [docs/RUST_REBUILD_PLAN.md](docs/RUST_REBUILD_PLAN.md) (v6.1).
- Final plan review: [docs/reviews/plan_review_r6_final.md](docs/reviews/plan_review_r6_final.md).
- The Python reference implementation stays in the separate repository
  `yumeminami/polymarket`.
