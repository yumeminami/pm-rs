# Independent continuous market capture

Base: `dc842bb`. The legacy recorder polls books every five seconds and its
reference arrivals are batched. Those inputs cannot establish continuous strategy
behavior. Add the planned `pm-recorder` executable, independently of the trading
owner. It cannot place orders or mutate an account.

## Contract and scope

Capture BTC/ETH five-minute markets through the existing public WebSocket reader.
Discover the current window and prefetch the next in its final minute; retain an
already subscribed previous window for five seconds. Record discovery responses,
validated token bindings, raw public market frames, connection generations/gaps,
and explicit subscription retirement. Use the existing optional authenticated
reference reader for exact Chainlink spot/TWAP facts. Its intentional redaction
contract remains: exact accepted decimals, source time, receipt time and raw
hash/length are retained; raw authenticated reference messages are not. Auth
acknowledgements and arbitrary error strings must never leak credentials.

The operator explicitly selects `books_only` or `chainlink` mode. The former is a
useful incomplete capture, never a substitute reference source or a qualified
strategy test. Source credentials remain in a separate private file. Reuse the
credential loader in the feed layer so both programs enforce the same checks.

Run length and total data bytes are bounded. Each invocation creates a new private
directory, never appends to an old run. A stopped or killed run is retained. A new
run starts fresh subscriptions; it cannot stitch an outage into continuous input.
Process supervision and seven-day parallel replacement acceptance remain later
work; this change does not replace any existing service.

## Ownership, ordering and bounds

One owner drains bounded transport queues and writes records. It records its UTC
and monotonic observation times as well as transport receipt times; the ordinal
is dequeue order, not an invented global exchange order. A single HTTP worker
keeps discovery latency off that drain loop. At most four markets/eight book
readers, one reference reader, one outstanding HTTP request and bounded pending
disk bytes exist. Stop all retiring readers before joining them. Transport queues
report overload as gaps; no loss is silently presented as coverage.

Use the existing fact-only segmented PMJ1 substrate in a separate directory and a
new registered `CaptureBatch` input kind. Batch at most 1 MiB or 128 records,
flushing on the owner's 100 ms check. This is a scheduling target, not a latency
guarantee: filesystem sync and reader shutdown can block the owner. At most one
unsynced batch is lost on kill. Every batch has explicit recorder schema and each
entry has consecutive ordinal and nondecreasing monotonic time. Normal shutdown
writes a final `end` record after stopping subscriptions. At the byte cap, queued
deliveries that cannot fit are counted there instead of written. It proves only
that capture closed cleanly, not uninterrupted market/reference coverage.

Reuse segment hashes/CRCs, durable rotation and exclusive writer locking. Add a
strict read-only fact archive reader using the same chain scanner, with a shared
lock. It refuses incomplete frames, orphan/temp publication, missing segments or
bad hashes without cutting or cleaning anything. Semantic verification requires
the recorder opening record and an end record, validates bindings and sequences,
and can export entries in order. A killed run lacks completion; recovery of a
torn prefix is a separate explicit future operation. Do not silently repair it.

## Alternatives and compatibility

Running a paused trading engine as a recorder would couple data collection to
account recovery and risk losing independently useful raw inputs. A second Python
collector or custom WAL would duplicate existing checked transport/persistence.
A new program crate adds one local package, no new third-party library. The
measured default graph before this change is 97/100 packages, 16/16 direct external
dependencies. Capture uses the already optional WebSocket graph, whose release
budget exception remains unresolved; do not hide it by excluding packages.

Existing engine formats, normalized strategy inputs and reference parser behavior
stay unchanged. Offline recorder verification is available without enabling
network capture. The recorder's order is not the engine's consumed-event order;
a future replay adapter must explicitly handle receipt availability and gaps.

## Verification

Exercise malformed records, clock/ordinal regressions, binding mismatch, size and
duration bounds, strict read-only behavior, lock exclusion, segment rotation,
corruption and killed-process incompleteness in Debug and Release. Independent
HTTP/WebSocket peers supply books, authenticated references and disconnects;
secret canaries must not appear in files/stdout/stderr. Run a bounded real public
capture across rollover, record binary/source provenance and inspect actual data.
This does not establish FVM replication or fill calibration.

## Measured capture corrections

The first 330-second public capture closed cleanly across rollover/rotation but
recorded 46 `stream-backpressure` gaps. The existing trading reader deliberately
disconnects immediately when its 64-slot queue is full. For the recorder only,
keep that same queue and memory bound but retry a full publication for at most
500 ms, checking stop/reset and yielding to a one-millisecond timer. A sustained
stall still disconnects and records a gap. Default trading readers retain their
immediate failure policy. Record the selected wait policy in public sources.
Queued receipt clocks are captured before waiting and stay unchanged. This is a
bounded acquisition tradeoff, not permission for trading on stale observations.

Expose static fold diagnostics through an additive book-fold method; existing
folds, readiness and state digests stay unchanged. Preserve malformed market
frames rather than weakening book checks to get a positive result. Re-read the
first capture with both paths and require the legacy reports to agree apart from
the new diagnostic counters.

The first unbuffered JSONL export timed out after 90 seconds. Buffer export writes
with a fixed 64 KiB `BufWriter`, retaining flush/fsync/error handling and exact
entry bytes. Compare the old partial prefix byte for byte and measure the complete
export on the same capture. Repeat real acquisition to inspect the bounded-wait
policy; different market periods cannot establish a controlled latency A/B result.
