# Authenticated recovery cost

Design, 2026-11-29. Baseline: `4fc0f7b`. The stopped synthetic cycle fixture
contains 37,015,009 bytes, 24,674 frames and 6,929 automation events spanning
285,921 ms. The unchanged Debug binary takes 72.24 seconds for offline INFO on
an Apple M4 / macOS 27.2. The original 60-second acceptance deadline remains.
The retained corpus and independent timing runs precede production changes.

A five-second CPU sample during replay attributes 3,429 of 3,596 samples to the
two automation digest calls. Account copying, CRC verification and untagged
record parsing are small contributors in that interval. The digest includes
the canonical JSON account summary. Building that summary repeatedly converts
nested JSON values back into new JSON value trees, including every instrument's
balance and authorization evidence, before serializing the same data again.

## Requirements

- Preserve every existing summary byte, automation digest, record version,
  financial check and replay rejection. Preserve old histories without rewriting.
- Keep fallible previews atomic: an invalid event, decision or digest must leave
  the caller's account unchanged. Replay must never acquire send authority.
- Measure old/new binaries on identical stopped journals, separately from CPU
  sampling. Compare complete outputs and verify unchanged journal hashes.
- Keep the 60-second full-cycle offline deadline; longer diagnostic timeouts
  measure a failure and do not convert it into acceptance.

## Mechanism

Move already-built JSON arrays and nested views into their enclosing object
instead of passing them through `serde_json::to_value` again. That conversion
serializes existing values into a new value tree, copying all keys, strings and
children. That first change measured 66.70 seconds for INFO and 66.83 seconds
for resimulation on the retained corpus, still outside the acceptance deadline.
The account, order and instrument summaries therefore use direct typed
projections as well. Their fields preserve the old map's exact lexicographic
order and existing omission/null rules. Nested dynamic views remain sorted JSON
values; the surrounding serializer visits them directly without copying them.
Money and qualification are still recomputed from the account on each call.
There is no summary cache to invalidate when a feed, clock, balance or order changes.

Retain the previous summary builder as a test-only reference. Compare bytes,
not just parsed JSON, across legacy and portfolio states. The retained full
cycle journal provides an independent old-binary oracle for every before/after
digest, including changing qualifications, actual receipt accounting, source
loss, restart and new instrument registration.

For explicit policy resimulation, reuse the already validated planned account
instead of computing the same transition a second time. Validate the recorded
decision bounds and exact record equality before publishing that preview.
Ordinary recovery continues applying recorded operations without running policy.

The direct projections alone still exceeded 60 seconds. A second CPU sample
confirmed digest work remains dominant. Reuse a verified result digest only
between immediately adjacent automation records in the same recovery loop.
The marker has a private constructor, is consumed once, and is produced only
after a successful atomic apply. At the start of **every** frame iteration the
loop takes the marker; any other record, including a skipped segment start,
discards it. Thus no balance, clock, authorization, order or control mutation can
intervene. Live planning and standalone apply always compute the predecessor.
The before digest is still compared, and each after digest is always computed
from the resulting account. This saves 1,280 redundant predecessor hashes in
the retained 6,929-event corpus without changing accepted history or state.

## Alternatives and limits

Raising the deadline or changing compiler optimization settings would not
remove the repeated work. Caching a summary across events risks stale funding
or metadata: even a clock/feed event can change qualification without a fill.
Changing the digest format would add migration debt. These are not part of this
change. No new dependency, thread, unsafe code or persistent format is needed.

Faster replay does not bound cumulative history. The authenticated single
segment, resident order/market limits, retirement, live qualification, calibrated
paper fills and long-duration/Linux validation remain separate unfinished work.
The fixture's log rate is measured evidence for this synthetic workload only,
not a production growth forecast.
