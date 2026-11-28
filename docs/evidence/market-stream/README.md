# Public order-book stream evidence

Measured on macOS 27.2 arm64 with Rust 1.93.0, 2026-11-28. Public reads used
no wallet/API credentials. All order exercises used independent loopback peers;
no live order was submitted. [Design and configuration](../../MARKET_STREAM.md).

## Actual public input

The initial [direct Rust attempt](public_direct_attempt.json) timed out. The
[independent network diagnosis](network_diagnostic.json) found that direct egress
also failed in curl, while the host's existing local proxy returned a WebSocket
101 upgrade. Curl's later timeout was its intentional five-second observation
limit, not a rejected proxy handshake.

After adding explicit local CONNECT routing, the [release reader](public_proxy_release.json)
connected with end-to-end certificate/hostname verification and received one
snapshot followed by six aggregate price-change frames. It observed 15 seconds
after the first live book, stayed in generation 1 and reported no parse fault.
Initial `snapshot-required` and `stream-connecting` are expected startup states.
The selected public market had 92 bid levels and two ask levels. Its final book
observation was 4.8 seconds old, so `live:false` correctly coexisted with an online
connection and a valid historical snapshot. This is a short compatibility sample,
not an availability, throughput, profitability or soak qualification.

[Metadata bytes](public_metadata.json) and [exact recorded stream inputs and decisions](public_frames.json)
are retained. The fixture records the source journal and metadata SHA-256s. The
release engine verified the journal on offline replay before extraction. A
separate Python Decimal/dict reference recomputes all book levels, timestamps,
best prices and canonical digests from those raw messages; [all seven match](public_reference.json).
The Rust integration test also replays every captured message and matches its
complete durable decision. This verifies our canonical book digest, not the
venue's opaque `hash` field. No upstream consecutive sequence is available.

```sh
cargo build --release -p pm-engine -p pm-ctl --features pm-engine/market-stream --locked
python3 scripts/probe_public_book.py --proxy http://127.0.0.1:7890 --observe-seconds 15
python3 scripts/verify_book_capture.py
```

The proxy port is host-specific; omit `--proxy` for direct egress. The public
probe selects a current active market and therefore does not reproduce identical
future bytes. It initializes a paused synthetic account, uses a loopback order
route, issues no order command and verifies offline replay after shutdown.

## Independent process and failure checks

The [release oracle](release_book.json) uses its own Python WebSocket framing,
masking checks, HTTP upgrade and CONNECT proxy. It checks exact subscription,
snapshot/delta/deletion, fragmentation, empty books, canonical book digests,
malformed/crossed input resubscription, oversized-frame disconnect, application
PING/PONG, protocol Ping/Pong and the missing-PONG deadline even while fresh
market frames continue. It also checks proxy refusal and cancellation of a stalled
CONNECT socket, offline replay after peers disappear and refusal to remove an
enrolled feed from configuration. A trade print cannot refresh an old book.
INFO/PAUSE completes within one second in this small fixture with no foreground
order call; this is not a general production latency claim.

The [fault build](fault_book.json) pauses the actual owner after a public frame
commit, before applying it. More frames fill the 64-slot reader queue. The peer
observes disconnect and no reconnect while the gap cannot be delivered. Actual
SIGKILL follows; offline replay includes the committed snapshot exactly once and
excludes all queued-only inputs. A new service starts paused, obtains a new
snapshot and completes the same process oracle. The observed sent-frame count
depends on scheduling and is not a throughput measurement.

The [existing accounting flow](release_maintenance.json) also passes with the
feature-enabled release binary and no book configuration: V3 budget BUY, two
finalized fills with the later receipt first, SIGKILL/restart without signing
keys, fresh balances/authorization, and SELL. Final synthetic balances are
10.26 collateral, 0.5 shares and 0.04 fees, with exactly two POSTs and no replayed
orders. This preserves the accounting path; it does not prove simultaneous feed
and accounting capacity under sustained load.

```sh
bash scripts/ci_market_stream.sh
```

CI runs this experimental feature separately after the default `scripts/ci.sh`.
The feature script uses local peers and the captured public fixture, not live
network access. Default CI passed 385 workspace tests and 73 process tests;
feature CI passed 393 workspace tests. The release selection passed 82 library
tests and eight book integration tests. All completed tests passed; two existing
opt-in long tests remain ignored in each full workspace run.
[Validation](validation.json) records final counts, binary sizes,
log hashes, source patch provenance and configuration coverage. The old layer
probe's unconditional second `extern crate alloc` was removed because pm-types
now imports alloc itself; negative probes still require their specific diagnostic.

The restored default release passes the [legacy control runtime](legacy_runtime.json)
and [refuses a feature journal](default_reject.json) instead of silently dropping
book records. The feature reader's [direct loopback route](release_book_direct.json)
is checked separately from its proxy route. Final default artifacts contain no
fault-injection feature.

## Limits and promotion decision

The default graph remains 16 direct / 100 total packages; the feature graph is
18 direct / 115 total. Both counts include the same 14 workspace packages in the
total. The feature is experimental pending the plan's dependency exception;
testing it does not silently raise the cap. [DEPS.md](../../../DEPS.md) records
the exact pins, alternatives and measured executable cost.

This is an observer, not strategy orchestration. FeedGap cancellation of
strategy quotes, exchange-time qualification and freshness checks at actual
order writes must precede automated quoting. The original dual_mm/WVM source and
parameters remain needed for a faithful port. Additional strategy feeds, remote
open-order/orphan reconciliation, independent heartbeat/kill, live wallet/venue
authorization and signing acceptance remain separate work. Local observation
age cannot prove publisher completeness or exchange event freshness.

No Linux/cross-uid execution, long-duration capacity, resource/latency benchmark,
disk/power-loss or live-funds qualification is claimed. Journals grow with input
history; replay cost and archival still need measurement. Foreground order
operations remain synchronous. The two pre-existing opt-in long tests remain
unrun. These results improve the input path and recovery evidence; they do not
establish industrial readiness.
