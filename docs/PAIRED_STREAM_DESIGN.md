# Authenticated reference input and paired streaming owner

Base `8de0a62` executes a paired strategy on normalized recorded inputs. The next
path connects current reference prices and both public outcome books to that same
owner, including durable provenance and authenticated local pause/resume. It must
not become a second account or bypass the execution budget. Discovery/rollover,
current parameter provenance, calibration and production qualification remain
part of the full destination.

## Reference boundary

Use PolyBolt's current CLOB-authenticated connection with a separate Chainlink key.
Support BTC/ETH spot and 60-second TWAP only. Every subscription gets its own
request ID, so acknowledgements can identify the symbol even when they carry only
the channel. Require authentication acknowledgement before subscription and an
actual Chainlink acknowledgement before accepting a series. Check every payload's
provider too. Count provider sequences per connection/channel, including snapshots;
each symbol/channel also needs its own initial snapshot. Empty snapshots grant no
model coverage. Reject gaps, dropped frames and future timestamps.

The official [overview](https://docs.polymarket.com/api-reference/live-data/overview)
and [machine-readable schema](https://ws-live-v2.polymarket.com/asyncapi.json) were
checked on 2026-11-28. The schema confirms a source field on both crypto TWAP
snapshots and live points. Legacy RTDS text PING and price scaling do not apply.

Parse `full_accuracy_value` with checked decimal integer arithmetic. Preserve its
exact text and round once to model micros, nearest with ties to even; zero, overflow
or out-of-contract prices fail closed. Do not use the approximate JSON `value`
as a fallback. Deliver only validated public projections, raw SHA-256/length and
bounded static fault codes. Auth frames, error text and unknown peer strings must
not enter journals or diagnostics. This is deliberate data minimization: raw
reference-frame bytes are not retained, and their hash alone cannot reconstruct
them. Exact accepted decimal facts remain independently verifiable on recovery.

## I/O and credentials

Reuse the existing TLS/proxy/WebSocket transport primitive without changing market
stream origins, subscription bytes or heartbeat behavior. Reference origin is
exactly the official WSS host/path, with numeric loopback WS for independent tests.
No redirects or credentials in URLs. A private regular credential file is read
only by the service; its contents/path do not enter the source binding. Owned
credential buffers use the already available zeroize package. Transport/library
internal copies cannot be claimed to have been wiped.

Each reader owns a current-thread runtime and bounded queue. Status becomes offline
before a gap is queued, including backpressure. The owner rechecks status before
processing queued facts or controls; old generations grant no readiness. Network
waits are bounded and dropping a reader cancels its loop. Respond to server pings,
use an application pong deadline, and reconnect with bounded jitter. Authentication
and policy failures stop retries; transient failures back off. Honor Retry-After
or stop when its requested interval is outside the supported bound.

## Single owner and recovery

The paired owner remains the sole journal writer and account owner. A new streaming
session records public source bindings, increments the local-control session,
pauses and invalidates coverage. A source disconnection fences its affected series
and quotes before scheduled arrivals are considered. Retain unrelated market
observations; do not create an endless pair of mutually resetting subscriptions.

Validate a complete raw market frame before exposing any normalized effect. Run
the strategy once after the frame, not between two updates inside that frame.
Persist validated reference facts, raw public-market evidence, control provenance,
concrete decisions and executions. Recovery applies recorded decisions and checks
the input/normalization contract without constructing network clients; explicit
resimulation reruns the policy. Existing normalized paired and manual paper journal
meanings and hashes must remain intact.

Use the existing peer-UID control socket and durable session checks. INFO exposes
source generations/readiness/faults and the account. Pause, resume, cancel-all and
shutdown remain bounded commands. A credential or feed error never creates order
authority. Actual network order placement is still outside this experiment.

## Verification

First prove exact decimal normalization, acknowledgement binding, interleaved
symbol sequences, snapshot barriers, malformed/future data and secret redaction.
Then use independent local WebSocket peers and actual engine/control processes to
show authenticated reference input plus paired books driving reservations/fills,
provider/sequence/backpressure fences, reconnect, restart-paused behavior and
offline recovery/resimulation. Keep the existing source, paper and paired gates.
No real keys are needed for these tests; no live-feed availability is inferred
from them. Check feature graphs explicitly: the existing optional WebSocket graph
is over the default dependency budget and remains an unresolved release issue.
