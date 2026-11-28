# Persistent execution runtime (design before implementation, 2026-11-28)

## Requirements and scope

The current executable opens and closes its writer per command. Add an actual
long-lived writer and local operator client, while retaining journal-before-send,
recovery without resubmission, actual-execution accounting and all existing live
qualification gates. The full rebuild still requires feeds, strategy, independent
pm-kill, heartbeat, recorder and operational qualification; this runtime does not
replace those requirements with command polling.

`pm-engine serve DIR SERVICE.json` owns one existing account and its journal lock
for the process lifetime. `pm-ctl` talks to its Unix socket. Commands include INFO,
PAUSE, RESUME with approval reference, PLACE with explicit input, CANCEL,
CANCEL-ALL and SHUTDOWN. Supported account versions are 2–5. Mock transport and
authenticated CLOB transport use the existing validated paths. Production POST
remains prohibited. No strategy or implicit placement is introduced.

The service polls known active or reconciliation-pending orders one at a time, fairly, on an explicit
bounded interval. It never recreates a POST permit. Pausing inhibits placement
but permits lookup and cancellation. Runtime management becomes durable: an
account that has entered service mode cannot bypass pause/restart policy through
the old one-shot place command. Every service start durably pauses; resumption
requires a current session and explicit approval. Shutdown pauses durably before
exiting; it does not claim that orders were canceled.
Cancel-all is a durable job: it pauses placements and processes one known order
per cycle, querying before canceling. A restart retains the job and starts paused.
Unknown orders stay reserved and unresolved; completion requires every known
order to be terminal, and does not imply that missing execution receipts are
accounted. This is not discovery/cancellation of all orders in the remote wallet.

## Ownership, control and bounded work

The main thread exclusively owns Engine/Writer/Account. One Unix listener thread
owns a current-thread Tokio runtime and bounded client tasks. A bounded channel
transfers complete validated requests and reply channels to the owner. No client
thread can mutate money, append journal facts or create permits. Read/write and
queue deadlines are explicit; expired requests are rejected before execution.
Timeout after execution starts is ambiguous, so clients do not automatically retry.
Input JSON and output sizes, active clients and queued requests have fixed limits.

The subsequent [continuous accounting extension](SERVICE_MAINTENANCE.md) adds one
optional read worker with at most one admitted job: a trade page, receipt, balance
round or authorization round. It owns no account, writer or send permit. The owner
validates and commits each result; elapsed time includes time waiting for the
owner. Enrollment persists across restarts and requires maintenance configuration
on subsequent starts. A new process must obtain fresh trade-scan coverage.

The socket is 0600 in a directory owned by the process uid without group/other
write access. The server checks each connection's OS peer uid, using Tokio's Unix
credentials interface. A socketpair supplies the server's own uid without shell
commands or unsafe code. Holding the account lock precedes stale socket cleanup;
refuse a live/foreign socket. Cleanup removes only the inode this process bound.
The socket must be outside the journal directory (including its descendants),
whose strict inventory must remain recoverable after SIGKILL. A listener can
queue a request while the Start record commits; the owner executes none before
that paused state is durable. Active-socket probing has a 300 ms deadline.

Network calls retain their existing per-operation timeouts. The first runtime
uses the existing synchronous owner-side operations; control replies can wait for
one operation. It is not a latency-qualified event-driven feed engine. Poll one
order per cycle and do not catch up missed cycles in a burst. Disk errors stop
the owner rather than letting a partially failed writer continue. Protocol or
input rejection returns a bounded error, not untrusted raw authenticated data.

## Persistent stop and actual dispatch

State root is the journal directory's parent (`/var/lib/pm/` in deployment,
isolated roots in tests). STOP lives there, on the journal filesystem. A validated
StopFence retains the canonical root's device/inode; changed, missing or
unreadable roots fail closed. Any STOP directory entry, including malformed data
or a symlink, stops engine startup before journal/credential/socket access.
Startup returns status 78. INFO/cancellation through the engine are also stopped;
the independent emergency tool must not depend on starting this engine.

The fence is checked before preparation and at actual socket writes/flushes/
shutdown, including buffered TLS ciphertext, for both authenticated and mock
POST. Query/cancel venue methods remain usable without a placement fence by the
future independent pm-kill. A committed but suppressed POST remains unknown and
reserved; the permit cannot be retried. Bytes already written are in-flight risk,
not proof of cancellation. This does not implement SIGSTOP or the 15-second
in-flight settlement fence from plan 2.4.

`pm-ctl stop STATE_ROOT STOP_ID REASON` publishes a versioned latch by temporary
write, file fsync, rename and parent fsync. This command reports only a latch,
not a successful emergency cancellation. `clear-stop STATE_ROOT STOP_ID APPROVAL`
is explicit and rejects a stale id. A separate OS file lock serializes latch
publication/clear. A bounded, fsynced audit entry precedes removal; parent fsync
follows removal. Interrupted clear can leave/reinstate STOP and never grants
automatic service resume. The latch is never deleted by startup or recovery.
Publication precedes the audit append, so a full/failed audit cannot prevent an
otherwise writable STOP. Such a command can return failure with STOP already
latched. Clear requires a successful audit first and leaves STOP on failure.
The CLI waits at most two seconds for a contended latch lock, retrying only Busy
(which means no mutation started). Engine write guards never wait on that lock.
Actual socket polling holds a shared STOP lock through each nonblocking write;
publication/clear use the exclusive lock. A pending socket poll releases its
lock and checks again on the next poll. Thus publication cannot race between a
successful guard and that write. Before unlinking STOP, clear durably increments
`STOP.cleared` generation. Every existing fence retains its captured generation
and becomes invalid, even if stop and clear both happen while its engine is busy.
A fresh service must start paused and be explicitly resumed.
Only trusted local state roots are supported; hardening against a malicious
same-uid process or privileged mount replacement is not a claimed boundary.

## Persistence and compatibility

Add a discriminated runtime-control schema 1 inside Control records. Record the
action, session, actor uid, request identity, reason/approval and explicit wall
time; replay recomputes the resulting runtime state. Unknown schemas or altered
decisions fail closed. Existing order-control records and accounts without any
runtime-control record retain their exact serialization/meaning. Old readers
reject new runtime records rather than silently ignoring a pause.

Stop-file I/O belongs in pm-journal's existing standard-I/O layer. Core arithmetic
and signing remain free of clocks, files and threads. Add pm-ctl as a program
crate using already-present dependencies; do not add third-party packages or
relax the graph limit. No unsafe code, retry middleware or connection pool.

## Validation

Run real engine/client/independent venue processes. Verify exclusive ownership,
socket permissions/peer identity, bounded malformed/slow clients, live INFO,
pause and explicit resume, polling, cancellation and clean shutdown. Kill the
owner and prove restart is paused and does not repost. Test durable stop/clear
boundaries, stale clear ids, malformed STOP, startup status 78, and a held permit
whose actual write is blocked after the latch appears (plain and TLS buffers).
Verify money, request counts, compatibility replay and secret canaries; exercise
default release separately from fault-injection builds. Record platform-specific
limits, skipped long tests and the still-missing full emergency-stop workflow.

## Operator interface

Place `service.json` in a private state directory outside the journal:

```json
{"version":1,"socket":"ctl.sock","poll_ms":1000,"transport":{"kind":"mock","address":"127.0.0.1:PORT"}}
```

For an existing authenticated account, transport is instead
`{"kind":"clob","config":"clob.json"}`. Config and socket paths resolve relative
to the service configuration file. Signing keys use the existing credential
directory; cancellation and querying do not load signing keys. Configure the
account's market before starting service. Without maintenance, qualify balances
and authorizations with the existing one-shot commands. With maintenance, the
paused service can bind and qualify them automatically using its two providers.

```sh
pm-engine serve /private/state/journal /private/state/service.json
pm-ctl info /private/state/ctl.sock
# Read runtime.session from INFO; 1 below is only an example.
pm-ctl resume /private/state/ctl.sock 1 resume-001 reviewed-approval-001
pm-ctl place /private/state/ctl.sock 1 place-001 intent.json
pm-ctl pause /private/state/ctl.sock 1 pause-001 'operator pause'
pm-ctl cancel /private/state/ctl.sock 1 cancel-001 1
pm-ctl cancel-all /private/state/ctl.sock 1 cancel-all-001
pm-ctl shutdown /private/state/ctl.sock 1 shutdown-001 'maintenance'
pm-ctl stop /private/state incident-001 'operator stop'
pm-ctl stop-status /private/state
pm-ctl clear-stop /private/state incident-001 reviewed-approval-002
```

Use unique incident ids; clear matches the currently published id. Successful
cancel-all acknowledges the persisted job; observe `runtime.cancel_all` and
individual order states for completion. A missing reply is ambiguous: inspect
INFO before deciding what to do. Request ids identify audit actions; they are
not a general response cache. Duplicate intent ids cannot create a second POST.
No command retries placement. The engine exits 78 for STOP, generation changes,
or an unreadable/contended stop fence. Configure a supervisor not to restart
status 78 automatically. Clear alone never restarts or resumes the service.

Protocol version 1 is a big-endian u32 byte length followed by one JSON request
and one JSON response per connection. Request fields are `version`, `session`,
`request_id`, and tagged `action` (`{"command":"info"}`, for example). Responses
contain `version`, matching `request_id`, `ok`, bounded `code`, and `data`.
Unknown fields/actions and foreign peer uids are rejected.

| Bound | Value |
| --- | ---: |
| Request / response | 16 KiB / 1 MiB |
| Active clients / queued requests | 16 / 16 |
| Frame read or write deadline | 2 seconds |
| Queue expiry / client reply deadline | 10 / 30 seconds |
| Order count (including historical orders) | 512 |
| Poll interval | 100–60,000 ms, no catch-up burst |
| Stop audit | 16 MiB admission bound, one bounded entry may cross it |

Each cycle handles at most one order. Single-order cancel may perform a lookup,
DELETE and confirming lookup; control is not preemptive during these operations.
Disk stalls are not bounded by network deadlines. Persistent query history grows
on disk; archival/rotation, sustained-load qualification, cross-uid/Linux runtime
tests remain outstanding. Automatic receipt/funds/authorization refresh is now
available through the optional maintenance configuration. Unexpected owner
errors terminate the process; restarting pauses it. The runtime neither books
money from order status nor silently treats a missing receipt as a fill.

The new workspace member consumes the existing graph's last package slot:
100 packages including workspace crates, 86 external, 16 direct external.
No dependency limit was raised. Later executables require reducing the graph or
reusing an existing package; they must not silently relax the cap.

## Experimental public book observer

The optional `market-stream` build accepts `book_feed` configuration alongside
maintenance; see [configuration and constraints](MARKET_STREAM.md#operator-interface).
The reader has no signing or order authority. It can run while paused, and does
not turn operator order commands into a strategy. `INFO` adds `book_stream` for
ephemeral connection/freshness and `book_feed.historical` for the durable fold.
An enrolled account requires feed configuration on every start. Each new runtime
session clears readiness and gets a fresh snapshot; offline `info` reports only
the historical fold. Default builds reject the new configuration/journal records.

This enabled build measures 18 direct / 115 total dependencies and is explicitly
experimental pending the plan's dependency exception. The earlier 16 / 100 count
still applies to default builds. Feed-driven quote cancellation and freshness
checks at actual order writes remain prerequisites for strategy integration.
