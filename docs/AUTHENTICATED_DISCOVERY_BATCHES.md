# Shared authenticated trade-page reads

Design before implementation, base `e9b7111`.

## Problem and scope

The maintenance worker scans every signed order, including canceled orders,
because a completed REST scan does not prove that a late execution cannot appear.
The service requires each order's complete scan to be at most 30 seconds old.
Currently, orders for the same asset and cursor cause identical HTTP requests.
This multiplies network work by order history even though the response already
contains allocations for all those orders.

The [official trade endpoint](https://docs.polymarket.com/api-reference/trade/get-trades)
filters by maker address, asset and cursor; order hash and side are checked when
projecting the returned rows. Share one read for up to 512 due orders with the
same wallet, asset and cursor. Keep per-order evidence and scan coverage. This
removes duplicate network reads; it does not solve authenticated order retirement,
automation's 512 resident-order bound, instrument retirement or long-duration qualification.

## Contracts

- Validate the bounded, nonempty list before network I/O. Every expected order
  has the same credential owner, wallet and asset, and a unique nonzero hash.
  The existing origin restriction, HMAC, cursor encoding, 1 MiB response limit,
  1,000-row limit and authenticated error redaction remain in force.
- Decode the response once. Route each taker hash or maker allocation to its
  exact expected order; still verify owner, wallet, asset and side. An unrelated
  allocation cannot create a fill. Duplicate allocations/trades and malformed
  responses reject the whole batch. Return results in requested order, including
  an empty projection for orders absent from the page.
- The existing single-order API uses the same parser and wire validation. Each
  result retains the same provider, response digest, timestamp and cursor. The
  journal keeps existing Start/Page/Fault records: no new persistent format or
  trusted side index, no money changes, no send authority.
- The single owner chooses a fair next due order, then adds other due orders in
  that exact query scope. It retains independent visited cursors, head-pass proof,
  completion age and retry deadlines. A broken scan cannot confer freshness on
  another order. New orders arriving during a read are excluded and remain stale.
- Validate result membership and scope before recording any returned page. On
  network/parse/deadline failure, fault every participating order. Keep the
  three-second read-result deadline and 30-second coverage gate. Completion age
  is based on read admission, so processing a large batch cannot refresh old data.
- Each per-order record remains durable before its state changes. A crash between
  two records leaves an ordinary partial scan. A new process has no in-memory
  freshness authority and requires a complete pass from the head for every order.
- One existing worker, one bounded job/result, no extra threads, background caches,
  relaxed retirement rules or changes to production placement qualification.

## Alternatives and validation

Increasing scan age or dropping canceled orders would weaken evidence coverage.
Caching raw pages across rounds would need an additional age/identity protocol.
Adding parallel workers would still repeat the same reads and complicate ownership.
Batching the exact existing query avoids those changes.

Compare a shared response against the old single-order parser on taker and maker
fixtures, both sides, unrelated rows, missing/duplicate identities and invalid
ownership. An independent HTTP peer verifies one authenticated request and secret
redaction. Scheduler tests cover multiple assets, different cursors, bounded
batches, late trades after cancellation, delayed results, failed batches, incomplete
head passes and restart between committed results. Run Debug/Release venue and
engine checks plus relevant process scenarios; report request counts separately
from measured time, and preserve any failed trials.

[Implemented behavior, measurements and compatibility evidence](evidence/discovery-batches/README.md).
