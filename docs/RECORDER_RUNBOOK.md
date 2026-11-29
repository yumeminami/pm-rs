# Continuous capture with pm-recorder

`pm-recorder` records public five-minute BTC/ETH markets independently of trading
accounts. It discovers current markets, subscribes to both tokens, prefetches next
markets in the final minute and retires previous subscriptions five seconds after
expiry. Each invocation creates a new private directory. There is no order
submission, signing, balance access or account recovery.

## Build and run

```sh
cargo build --release -p pm-recorder --features capture --locked
target/release/pm-recorder check-config examples/recorder-books.json
target/release/pm-recorder record /tmp/new-public-capture examples/recorder-books.json
```

The example runs for one hour with a 1 GiB data cap. Configurations require an
explicit duration (1–86,400 seconds), byte cap (16 MiB–8 GiB), mode and BTC/ETH
symbol set. Duration uses monotonic time; market discovery uses UTC. Shutdown can
take longer while bounded requests finish and disk writes sync. Discovery retries
after five seconds on failure. Reference authentication/provider failures park
that reader while public book capture continues.

If an existing local HTTP CONNECT proxy is required, explicitly set `market_proxy`
and `lifecycle_proxy`, for example `http://127.0.0.1:7890`. Reference capture can
separately set `reference_proxy`. Environment proxies are ignored. Only existing
fixed production TLS origins or numeric loopback fixture origins are admitted.
Proxy values and credential paths do not enter recorded public source definitions.

For reference collection, use the Chainlink example and a separate private file:

```sh
target/release/pm-recorder record /tmp/new-chainlink-capture \
  examples/recorder-chainlink.json /private/path/reference-credentials.json
```

The file must be a nonsymlink regular file, owned by the service UID, with no
group/other permissions and at most 4,096 bytes. Its JSON fields are `api_key`,
`secret`, `passphrase`, `chainlink_api_key`, as in the
[paired stream](PAIRED_STREAM_RUNBOOK.md). Never store actual credentials in
examples/evidence. `books_only` refuses credentials and is inherently incomplete
for strategy comparison. Neither mode substitutes another reference provider.

## Inspection and export

```sh
target/release/pm-recorder verify /tmp/new-public-capture
target/release/pm-recorder export /tmp/new-public-capture /tmp/capture-entries.jsonl
# Inspection/export also build without network capture.
cargo build -p pm-recorder --locked
```

The directory is a fact-only PMJ1 chain with 64 MiB segments. Kind 260 contains
`{"recorder_version":1,"records":[...]}`. Each entry has a consecutive ordinal,
owner UTC `observed_ns`, monotonic `observed_mono_ns`, and a tagged record. Delivery
records also retain transport receipt clocks. Public market text retains source
timestamps. Reference facts retain exact decimals, source time and original frame
SHA-256/length; raw reference messages are intentionally unavailable. Auth frames
and arbitrary peer errors are not retained.

The ordinal orders recorder dequeues, not cross-connection exchange events. Never
backdate availability to source timestamps. The book protocol has no global
gap-proof sequence; connection/gap events and local sequences reveal observed
interruptions without proving the absence of upstream loss.

Verification takes a shared lock and refuses a live writer. It validates segment
links/CRCs/seals, source bindings, ordinals and receipt order, discovery/token
identity, stream generations, reference snapshot order, and closure after retiring
subscriptions. No repair, cleanup, truncation or network I/O occurs. A missing end
record produces `complete: false` and a nonzero CLI exit. Torn frames or unfinished
rotation are refused unchanged. Export requires completion and a new destination
outside the capture directory; each output line is one entry in recorded order.

`complete: true` means normal closure. It does **not** establish useful data,
continuous coverage, ready model values, matching decisions or calibrated fills.
Inspect discovery failures, book frames/snapshots/gaps/invalid frames, reference
series/generations and arrival gaps. A no-data run can close normally and reports
zero markets. `strategy_qualified` and `fill_calibrated` remain false.
`invalid_frames` counts frame observations whose book fold remains invalid;
it can include later messages received before a usable snapshot restores the book.
`fold_errors` gives static reasons (for example timestamp regression, crossed
depth, best-price disagreement and snapshot required). `max_owner_delay_ns` measures
receipt-to-owner delay, including any bounded publication wait.

Batches contain at most 128 entries or 1 MiB, checked for flush every 100 ms.
The interval is not a hard latency guarantee: sync and shutdown may block. Before
the byte cap the owner stops acquisition, joins readers, reports unwritten queued
deliveries in `discarded_deliveries`, and writes a `byte_limit` end record. It never
deletes old data. SIGKILL can lose the unsynced batch and queued deliveries; an
incomplete run does not establish how much was lost. Start a fresh directory.

Recorder book delivery uses the same 64-slot queues as trading, with an explicit
500 ms maximum wait on a full slot. Short bursts can drain; sustained stalls still
produce `stream-backpressure` gaps. Stop/reset cancels the wait. This policy is
recorded as `book_backpressure_wait_ms`; an absent value in the first experimental
capture means zero/immediate failure. Existing trading readers still use immediate
failure and retain their stale-input safeguards.

## Deployment boundary

Retain a versioned binary and its SHA-256, source revision/patch, public config,
environment and exit status with each capture's external manifest. A mutable
binary path is not release provenance. Current scope is bounded manual capture
and process tests. Supervised Linux deployment/metrics, wallet-recorder replacement,
explicit torn-prefix salvage and seven-day parallel acceptance remain open.
The [bounded capture-to-strategy adapter](CAPTURE_REPLAY.md) now preserves recorded
availability and source fences; qualified real-input evaluation remains open.
Existing Python services remain in place.
The enabled WebSocket graph still needs the separate release-budget decision.

`bash scripts/ci_recorder.sh` runs protocol, corruption, SIGKILL, secret-canary and
byte-cap tests in both profiles. Its loopback peers do not prove live reference
access. Actual public capture evidence and exact validation are stored separately.

An explicit real-public probe freezes a supplied binary, records public config
and repository source hashes, samples process RSS, and hashes the closed archive:

```sh
python3 scripts/probe_recorder.py --output /tmp/new-recorder-probe --seconds 330
# Add --proxy http://127.0.0.1:7890 only when the existing local route is needed.
```

It uses no keys and is not part of CI. See the
[initial capture, corrective changes and repeat evidence](evidence/continuous-recorder/README.md).
