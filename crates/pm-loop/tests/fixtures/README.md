# Ireland live journal replay, 2026-12-10

The filtered copies from the box export at `/workspace/helm/wvm-live-1210/` contain 137 PREPARED and 52 WRITE_ATTEMPT records. The extractor joined 52 complete orders and skipped 85 incomplete orders. Nine complete orders met the backlog threshold.

| Source file | Original full-file SHA-256 (provided) | Filtered copy SHA-256 (verified) |
|---|---|---|
| ten.short-iso-precise.txt | 3503c3725b7274611c6fa3bdc2f96519ac7e93aa5aa9b2b99fe923fd9cd46e8c | d0a31bd96a8165e1f1ac50521ce42e585c2bdd79fa558b5bb8083da0f733ca89 |
| one.short-iso-precise.txt | 12e6d292b9db1192e71ee432595003be7233d857824251db67aa9bef9804053c | 5ca86f3f9ef07ab4d04c6057b69a7236b43c44d0ac0763fd19e2ca183d3613d8 |

Join PREPARED, WRITE_ATTEMPT and the first qualifying POST reply (ORDER or REJECT with `source=POST` and a numeric `request_us`) by unit and order number. Emit complete orders in numeric order within ten, then one. Count each incomplete order once. Count each additional qualifying reply in `duplicate_replies`.

| Interval or flag | Source | Derivation |
|---|---|---|
| Compute | WRITE_ATTEMPT | (book_receipt_to_write_ms − decision_to_write_ms) × 1,000,000 ns, with millisecond resolution |
| Sign | PREPARED | signing_us × 1,000 ns. A presign_hit=true uses a precomputed signature and understates cold signing time. |
| Commit | PREPARED | wal_wait_us × 1,000 ns |
| Send | POST reply | request_us × 1,000 ns, the POST round trip as observed by the Ireland process |
| Behind backlog | PREPARED | Assume wal_queue_us ≥ 1,000 means the order waited behind the journal backlog. Encode true as 1 and false as 0. |

Each order starts at T1 = 0. T2 = T1 + compute, T3 = T2 + sign, T3c = T3 + commit and T4 = T3c + send. Python computes reference ranks directly from the durations. Only the unit name, integer order number, cumulative nanoseconds and integer backlog flag enter the CSV.

These are approximate intervals from an Ireland live export. Its scope is historical context for the old path. It provides neither a box-to-venue measurement nor a measured T1–T4 baseline for the new loop.

Regenerate from the repository root with Python 3 and the standard library.

```sh
python3 crates/pm-loop/tests/fixtures/extract_wvm_stages.py /home/fengrongman/forge-pm-loop-notes/wvm-input crates/pm-loop/tests/fixtures
```
