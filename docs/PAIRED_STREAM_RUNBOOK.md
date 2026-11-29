# Continuous paired paper experiment

Build `paired-stream` to connect authenticated reference prices and both public
outcome books to the existing shared-account strategy. This is a **bounded,
fixed-market, uncalibrated paper experiment**. It sends no orders or wallet
transactions. It does not establish current strategy profitability, current fee
parameters, an actual Chainlink entitlement, or production readiness.

## Configure and start

Use the [paired configuration](PAIRED_PAPER_RUNBOOK.md) with actual token IDs,
current quote windows, tick/minimum size and explicitly identified parameters.
The historical fixture's window has expired and is only an offline example.
There is no automatic market discovery, rollover or payout in this fixed-market
mode. Expired inventory remains in shared risk. The optional
[cycle mode](PAIRED_CYCLE_RUNBOOK.md) provides public discovery, rollover and explicit
paper payouts with realized PnL across windows.

[Source configuration](../examples/paired-sources.json) maps each configured market
ID to a public market connection and its real condition ID. Its condition is a
placeholder; replace it. The engine opens one subscription for each outcome.
Configure one to eight active markets; both tokens must belong to the same
condition, and source symbols must exactly cover those markets. Book bindings use
the version-2 parser. Optional `proxy` on reference or market configuration uses
the existing explicit HTTP CONNECT proxy contract; credentials in URLs are refused.

The reference credential file contains exactly `api_key`, `secret`, `passphrase`
and `chainlink_api_key`, each a nonempty ASCII graphic string up to 512 bytes.
These are CLOB API credentials plus a separate Chainlink API key. Obtain them
through the official provider process. The file must be a regular non-symlink
file owned by the service UID, with no group/other permissions (for example 0600),
and at most 4096 bytes. Relative paths resolve against the sources JSON directory.
Do not put credentials in command-line values, source bindings or experiment data.
Owned credential buffers zeroize on drop; TLS/WebSocket internal copies have no
such guarantee.

```sh
cargo build --release -p pm-engine -p pm-ctl --features pm-engine/paired-stream --locked
target/release/pm-engine paired-init /private/experiment/journal /private/experiment/config.json
target/release/pm-engine paired-serve /private/experiment/journal /private/experiment/sources.json /private/experiment/control.sock
target/release/pm-ctl info /private/experiment/control.sock
# Read sources.runtime.session from INFO; substitute that value for SESSION.
target/release/pm-ctl resume /private/experiment/control.sock SESSION resume-001 experiment-approval
target/release/pm-ctl pause /private/experiment/control.sock SESSION pause-001 inspection
target/release/pm-ctl cancel-all /private/experiment/control.sock SESSION cancel-001
target/release/pm-ctl shutdown /private/experiment/control.sock SESSION stop-001 finished
target/release/pm-engine paired-info /private/experiment/journal
target/release/pm-engine paired-resim /private/experiment/journal
```

Create the experiment directory with mode 0700. Every service start durably
increments the session and pauses, clears input coverage and cancels paper
quotes. Resume requires an explicit current-session control request. Old sessions,
reused request IDs and manual place/cancel-one/live actions are refused. Cancel-all
immediately completes simulated cancellation and leaves the experiment paused.
After streaming starts, normalized reference/book/resume events cannot be mixed
into that journal. Explicit simulated finality remains an offline event; stream
fills remain provisional until that evidence is supplied.

Complete BTC/ETH profiles can be inspected and switched in the same paused account.
See [effective parameter commands](PAIRED_PARAMETERS.md) for the compare fingerprint,
strict document schema, unchanged old fees and restart/replay behavior.
The optional [cash-budget profile](PAIRED_BUDGET_TAKER.md) uses that same control
transaction. Pending takes hold cash until a post-latency book arrives; resulting
simulated executions report actual shares, cash and per-price fees.

## Inspect and recover

INFO includes `sources.runtime`, link generations/faults, reference snapshot
barriers, per-book parser state, the shared balances, concrete orders and fills,
valuations and the latest 64 orders/executions, with full record counts. Offline
`paired-info` retains all records and the latest policy decisions; control replies
omit the historical control-ID set to stay within the socket response bound.
A snapshot barrier is not sufficient
model history or a fresh price; inspect valuation reasons too. A link can be
online while its local data is fenced. Stop and fix authentication, provider or
policy faults; these park the reference worker instead of repeatedly retrying.
Transient connection/sequence failures reconnect with bounded jitter and new
snapshots. HTTP Retry-After is honored up to 600 seconds; larger or malformed
intervals park the worker. Server pings are answered and an application pong is
required within 30 seconds of a ping.

The service samples current UTC after dequeuing each input and checks it against
bounded monotonic intervals. INFO's `local_clock` shows the sample, anchor and
limits: 50 ms pair uncertainty, a 30-second maximum anchor age, and refresh after
15 seconds of valid elapsed time. Backward UTC, larger pair discrepancies and stale
anchors stop the service; restart still requires new snapshots and an explicit
Resume. This local check does not qualify exchange time or authorize live sends.
The recorded `received_ms <= event.at_ms` and queue-age checks remain strict.
See [clock design](PAIRED_CLOCK_DESIGN.md) for the reproduced false resnapshot and
its independent regression test.

The owner samples all link statuses as one recorded input before arrivals,
queued messages, clock ticks and controls. Old queued generations cannot restore
coverage. A reference gap clears price history and cancels quotes while retaining
public books. A book gap clears its affected outcome and cancels that market's
quotes while retaining the other outcome's observations. A changed tick cancels
quotes, records the new grid and requires a fresh connection snapshot.

Every market frame is validated in full before any matching; policy runs once
after its facts. Reference inputs retain accepted exact decimal strings and raw
frame SHA-256/length, excluding raw auth/control/error strings. Raw reference data
bytes are deliberately not retained, so their hash cannot reconstruct the source.
Both exact decimal normalization and provider sequence/snapshot rules are checked
again offline. Raw public book frames, source bindings, controls, decisions and
executions are journaled. Recovery applies recorded policy operations; `paired-resim`
recomputes policy decisions and compares them. The network feature is unnecessary
for recovery: a `paired-paper` binary can inspect and resimulate the journal.

## Bounds and evidence

Reference queue 64, message 64 KiB, snapshot 512 points per series; histories retain
at most 3600 accepted arrivals per symbol/channel. Each public book queue holds
64 frames, at most 128 KiB each. Overflow invalidates coverage. The experiment
retains at most 512 resident order objects, 4096 resident executions and 4096 control IDs
per session. [Terminal order retention](PAIRED_ORDER_RETENTION.md) releases ended
objects while retaining their immutable journal history and execution identities;
INFO exposes resident, archived and lifetime allocated order counts.
[Log rotation](PAIRED_LOG_RUNBOOK.md) preserves inputs in up to 4096 segments of
64 MiB each, with a bounded fingerprint cache and disk checks for old retries.
Account capacity still stops the experiment when resident evidence cannot safely
retire. Automatic market rollover is available through the cycle policy below;
[settled-market archival](PAIRED_MARKET_ARCHIVE_RUNBOOK.md) preserves identities
after paid markets leave memory. Long-duration qualification remains incomplete. No latency
or uptime SLO is claimed. Paper gap cancellation and public trade-side interpretation
still need real execution calibration.

Run `bash scripts/ci_paired_stream.sh` for pure boundary tests and independent
loopback peers. They use synthetic credentials, real engine/control processes,
known monetary expectations, offline recovery/resimulation, startup permission
checks, sequence/provider faults, heartbeat and a SIGKILL after committed fill.
The default dependency graph remains 16 direct / 100 total packages. The optional
WebSocket graph remains above that budget at 18 / 115; its exception is unresolved.
For automatic discovery and finite market rotation, see the optional
[cycle policy](PAIRED_CYCLE_RUNBOOK.md), which requires a fresh empty market registry.

See [design](PAIRED_STREAM_DESIGN.md) for assumptions and [evidence](evidence/paired-stream/README.md)
for the actual checked build, including environmental omissions.
