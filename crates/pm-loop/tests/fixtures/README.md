# Ireland live journal replay, 2026-12-10

The extractor reads the two original full files directly from `/workspace/helm/wvm-live-1210/`. The export contains 137 PREPARED and 52 WRITE_ATTEMPT records. The extractor joined 52 complete orders and skipped 85 incomplete orders. Nine complete orders met the backlog threshold.

| Source file | Original full-file SHA-256 |
|---|---|
| ten.short-iso-precise.txt | 3503c3725b7274611c6fa3bdc2f96519ac7e93aa5aa9b2b99fe923fd9cd46e8c |
| one.short-iso-precise.txt | 12e6d292b9db1192e71ee432595003be7233d857824251db67aa9bef9804053c |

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

Running the extractor on the original files reproduces the committed CSV and golden file byte for byte. From the repository root, supply the directory holding both original files as `<export-dir>`. The optional output directory defaults to the script’s directory.

```sh
python3 crates/pm-loop/tests/fixtures/extract_wvm_stages.py <export-dir> [output-dir]
```
