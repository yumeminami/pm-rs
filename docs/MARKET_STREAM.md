# Continuous public order book (design before implementation, 2026-11-28)

## Behavior and scope

The running service needs actual market input for the strategy pipeline. Add a
public market WebSocket, exact-decimal snapshot/delta normalization, a bounded
book owned by the engine, and durable input/decision replay. A disconnect,
malformed relevant update, lost local input, or update before a snapshot removes
book readiness. Reconnect obtains a new snapshot. Old journal data is historical,
never a live connection. Public trade prints do not change account money.

The current account has one instrument. Bind this stream to that instrument and
an explicit condition ID. Strategy ports still need the original dual_mm/WVM
source and parameters; neither invent a profitable strategy nor place orders
from a demonstration rule. This input path is preparatory to the same execution
service, not a replacement trading engine. Before strategy-driven orders are
enabled, FeedGap must cancel those quotes and freshness must reach actual writes.
Existing manual order inputs do not become feed-driven orders merely because an
observer is configured.

## Protocol evidence

The current [official real-time reference](https://docs.polymarket.com/market-data/realtime-data)
specifies the public `/ws/market` endpoint, `assets_ids` subscription, application
PING/PONG at ten-second intervals, snapshots and aggregate-size price changes.
Consume raw API messages, not the unified SDK's differently named projection.
The reference contains no consecutive sequence number for this stream. Local
receive numbers and connection generations detect local loss and reconnection;
they do not prove that the publisher emitted every economic change. Opaque book
hashes are retained, not claimed to be verified checksums. Best-price hints are
checked against the resulting local book when present.

Use the mature tokio-tungstenite 0.30.0 implementation, with handshake only;
retain the existing ring-backed TLS configuration and fixed root certificates.
Only the documented production WSS origin or numeric-loopback WS is accepted.
No redirects, userinfo, arbitrary paths or credentials. Incoming public bytes
are bounded at 128 KiB before JSON parsing. Unknown relevant schemas fail closed.

### Explicit local egress proxy (amendment before implementation)

The host's direct connection timed out, while an independent curl probe through
its existing numeric-loopback HTTP proxy received a 101 WebSocket upgrade.
Support an optional explicit `proxy` URL in stream configuration; do not infer it
from environment variables or operating-system settings. Accept only HTTP to a
numeric loopback address, with no credentials, query or non-root path. Hyper,
already in the graph, implements CONNECT to the already validated endpoint's
host and port; reject non-200 responses and bound headers to 8 KiB / 16 fields.
Use the same three-second deadline across proxy connect, CONNECT, end-to-end
verified TLS, WebSocket handshake and subscription. A scoped connection driver
is aborted on cancellation/error; the upgraded stream owns the tunnel afterward.
The proxy cannot select another destination or supply TLS roots. Logical source
binding remains the endpoint, condition and instrument, independent of the local
routing choice. Test CONNECT success, refusal and cancellation using independent
local peers, then retry the read-only public probe. No new dependency is needed.

## Ownership, order and bounds

One reader thread owns one current-thread Tokio runtime and one socket. It sends
immutable events through a capacity-64 channel. The service owner alone parses,
mutates books and commits journal records. A mutex protects only small connection
status and nonblocking reset admission; it is never held over network, filesystem
or blocking channel operations. Reset admission holds that lock through try-send;
the reader marks offline and drains old commands before changing generation, so
an obsolete reset cannot occupy the new connection's one command slot. The
receiver compares its book's generation with that status, so already queued
frames cannot appear live after transport loss. A separate capacity-one control
channel requests generation-bound resubscription and signals drop/shutdown.
INFO labels the replayed projection as historical. Its separate live flag requires
the active connection generation and a book observation at most two seconds old,
including owner-queue delay. Trade prints or transport PONGs do not freshen that
book observation. A quiet but connected market may therefore display as stale.
This is local observation age, not a verified bound on exchange event age or an
upstream completeness guarantee; strategy dispatch will need its own qualification.

Every connection starts with a new generation and every delivered text frame has
a consecutive receive number. On a full data queue, drop the connection, publish
a gap after already queued frames, back off, and acquire a new snapshot. Never
silently drop an update and continue the same book. Network operations have
explicit deadlines; the reader checks shutdown while waiting for input. Source
timeouts/reconnect do not block the account owner. Foreground order operations
retain their existing synchronous limits.

Pure book state lives in pm-types: sorted price levels, integer pips/micros,
1024 levels per side, positive snapshot sizes and zero-size delta deletion.
Apply batches atomically; reject crossed books, stale timestamps and capacity
overflow. The edge validates venue identifiers and JSON before those values enter
the core. The engine records bounded public bytes and the recomputed decision in
kind-13 extension records. Replay re-parses the bytes and checks the decision;
it creates no socket and recovers no live authority. Starting another service
session explicitly resets stream state. A bound stream cannot be silently
removed from service configuration.

## Dependency decision

An isolated Cargo resolution measured 18 direct / 115 total normal-edge packages
with tokio-tungstenite and futures-util, against the existing 16 / 100 cap.
Do not hand-write WebSocket framing or replace working cryptographic/date
primitives to hide this cost. Initially expose the reader behind the explicit
`market-stream` build feature. Keep the existing default graph and its cap; report
the enabled graph separately. Promoting this feature into the default release
requires the dependency exception in plan section 3.2. The implementation and
measurements must be reviewable before that decision. No implicit cap increase.

## Verification

Use independent Python WebSocket peers and captured/public schema examples.
Check snapshot plus batched insert/update/delete, empty books, exact decimals,
out-of-order timestamps, inconsistent hints, malformed messages, ping/pong,
fragmentation, oversized frames, disconnect/reconnect, queue overflow, operator
responsiveness and reader shutdown. Persist/reopen at input/decision boundaries,
reject forged decisions and prove replay has no network effects. Exercise release
with the feature separately from the default release and report both graphs.
Throughput, public endpoint compatibility and long-running capacity require
measured evidence; source code and loopback tests alone do not qualify them.

## Operator interface

Build the experimental reader and local client explicitly:

```sh
cargo build --release -p pm-engine -p pm-ctl --features pm-engine/market-stream --locked
```

Add this field to the existing service JSON, using the condition ID for the
account's opening instrument (the example ID must be replaced):

```json
"book_feed": {
  "version": 1,
  "endpoint": "wss://ws-subscriptions-clob.polymarket.com/ws/market",
  "condition_id": "0x<64 hex digits>"
}
```

If the host needs its existing local HTTP proxy, add an explicit
`"proxy":"http://127.0.0.1:7890"` inside `book_feed`, with the actual local port.
Omitting it means direct egress. Proxy credentials and remote proxies are not
accepted. TLS still checks the production hostname and fixed certificate roots.
The instrument comes from account initialization; no wallet/API credentials are
sent with public subscriptions. This observer supports service account formats
2–5. It can run while paused, alongside accounting maintenance.

`pm-ctl info SOCKET` shows `book_feed.historical` (replayable state) and
`book_stream` (`connection`, `book_age_ms`, `live`, `strategy_driven:false`).
`live` describes only a fresh book observation. It does not grant order authority.
After enrollment, every service start needs the feed config with the same logical
source, condition and instrument. Another service session discards old readiness.
Offline `pm-engine info DIR` creates no socket and has no `book_stream` field.
Default builds reject feed configuration and feed records; keep the feature
binary available to inspect or resume an enrolled journal.

Use `scripts/smoke_book_stream.py --proxy-route --heartbeat-timeout` after building
the release engine and client. Fault recovery uses a separate build with both
`market-stream` and `fault-injection`, then `--crash-and-overflow --proxy-route`.
`scripts/probe_public_book.py --proxy http://127.0.0.1:7890` is an optional public
read: it initializes a synthetic paused account and issues no order commands.
Its network result is observational, not a mandatory deterministic CI test.

Results and artifact provenance are in [the evidence directory](evidence/market-stream/README.md).
