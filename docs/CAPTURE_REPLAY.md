# Replay continuous captures through the shared strategy

`scripts/replay_capture.py` connects a verified `pm-recorder` archive to the existing
paired stream inputs, account, matcher and strategy. It then resimulates the
journal and compares its actual pre-decision states with the pinned Python model
and policy functions. It does not run a second independently evolving Python
account or establish FVM behavior, fill calibration or profitability.

```sh
cargo build -p pm-recorder --features capture --release --locked
cargo build -p pm-engine --features paired-paper --release --locked
python3 scripts/replay_capture.py /path/to/capture \
  --output /tmp/new-capture-replay --parameters examples/paired-parameters.json \
  --cash-micros 200000000 --diagnostic
```

The example parameter file is synthetic. Supply a frozen document; this tool does
not choose or fit parameters. Without `--diagnostic`, it writes an admission report
only (exit 2). Books-only runs, missing references, terminal reference failures,
discarded deliveries, bad clocks or unsupported bounds cannot proceed. Rejection
writes `quality.json`/`result.json` without creating a strategy journal. Missing
spot/TWAP channels and unsupported parameter contracts also reject before account
creation. A structurally complete recording is not automatically eligible.
For a repeatable offline demonstration, use the [frozen synthetic tape](../fixtures/capture-replay/README.md).

For accepted diagnostic runs, the new private result directory contains the exact
JSONL export, public config, parameters, binary/script/source fingerprints, input
projection, each input's original capture ordinal, account/journal, replay audit
and Python comparison. No network or credentials are used during replay. The
recorder and engine binaries must remain unchanged during the command.

Source provenance is resolved from this script's repository root, independently
of the caller's working directory. Extracted packages without `.git` report
`base_commit: null` and `source_revision_mode: unavailable_in_package`; they can
still replay. Preserve the independently verified package manifest to identify
their source revision. An unrelated caller/parent checkout is never used as the
package's revision. Script and binary SHA-256 values remain in every result.

## Timing and coverage conventions

Capture ordinal controls availability; events are never sorted by source time.
Owner UTC and monotonic receipt age round up to milliseconds. Backward UTC,
receipt-after-observation and adjacent wall/monotonic discontinuities over 50 ms
reject. A synthetic 250 ms idle clock fills scheduler intervals, with facts before
an equal-millisecond tick. This clock is explicitly not the original live strategy
scheduler or a qualified exchange clock.

The fixed universe includes at most eight observed market identities. Metadata is
predeclared, but every book starts offline and becomes available only through its
recorded events. Quote windows use offsets 30 through 270 seconds. Reference
statuses and facts retain their original interleaving; old queued facts after a
new generation are not retimed or reauthenticated. Raw book text, receipt clocks,
source generation and sequence pass unchanged into the existing fold.

An invalid/stale book or reference gap retains the engine's normal fences. The
recorder may later see a snapshot without the reconnect a live trading owner would
request; the adapter cannot invent that reconnect. It therefore retains the fence
until an observed new generation. This can conservatively suppress later trading.
Retired subscriptions are fenced, the account persists, and end-of-capture pauses
it. No resolution, settlement, finality, inventory reset or target-wallet labels
are inferred. Simulated fills remain uncalibrated.

Captures are limited to 600 seconds, one million source/normalized records,
8 GiB exported input and 256 MiB normalized JSONL. Existing account/order limits
and the 256 MiB audit limit remain intact. Large experiments can explicitly fail
those limits; no silent sampling, clipping or bound increase occurs. This bounded
adapter is not yet sustained multi-day strategy evaluation.

## Streaming owner input

`pm-engine paired-apply-lines DIR EVENTS.jsonl` accepts the existing `Event` JSON
schema, one complete newline-terminated event per line. It preflights a regular
file, up to 256 MiB / one million events / one MiB per line, with consecutive
sequences and nondecreasing timestamps. One open owner then applies each event
through its existing durable commit path. Resident state and retry bounds are
unchanged. Whole-file exact retries are supported, including archived identities.

Input must stay quiescent. Both passes are hashed, but a semantic error or in-place
file mutation during application can leave a committed prefix. This is not an
atomic batch; inspect `paired-info` and use the existing exact-retry contract.
Malformed framing/schema/order is rejected before opening the journal. The replay
runner uses a fresh result directory and does not automatically delete a failed
experiment. See the [design](CAPTURE_REPLAY_DESIGN.md) for the boundaries.

`bash scripts/ci_capture_replay.sh` uses independent loopback protocol peers. It
captures ready reference/book inputs, then injects invalid depth and reference
sequence gaps, replays the same tape in Debug and Release, and checks the Python
audit, unchanged original capture, exact retries and malformed-file rejection.
The fixture can wait up to 90 seconds for its fixed quoting window.
