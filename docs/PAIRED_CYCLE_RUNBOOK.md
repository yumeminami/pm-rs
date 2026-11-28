# Multi-window paired paper experiment

The optional `cycle` source policy discovers current/next BTC/ETH five-minute
markets and keeps one paper account across windows. Metadata, subscription changes,
result observations, simulated finality and payouts are journaled. INFO and offline
resimulation show the same account. No signed orders or chain transactions are sent.

## Start

```sh
cargo build -p pm-engine -p pm-ctl --features pm-engine/paired-stream --locked
target/debug/pm-engine paired-init /tmp/cycle-paper examples/paired-cycle-account.json
target/debug/pm-engine paired-serve /tmp/cycle-paper examples/paired-cycle-sources.json /tmp/cycle-paper.sock
```

Use a fresh directory and an account configuration with `markets: []`. Existing
fixed-market journals retain their original behavior and cannot be switched into
this mode. The example parameters are uncalibrated and the matcher is conservative.
Copy/edit the source example and provide its relative `reference-credentials.json`
using the private-file rules in [the stream runbook](PAIRED_STREAM_RUNBOOK.md).
The reference subscription still requires authorized CLOB and Chainlink credentials;
metadata/result readers make public GETs without those credentials. Do not paste
secrets into the source JSON, journal, commands or reports.

```sh
target/debug/pm-ctl info /tmp/cycle-paper.sock
target/debug/pm-ctl resume /tmp/cycle-paper.sock 1 cycle-resume paper-only-review
target/debug/pm-ctl pause /tmp/cycle-paper.sock 1 cycle-pause inspect-results
target/debug/pm-ctl shutdown /tmp/cycle-paper.sock 1 cycle-stop finished
target/debug/pm-engine paired-info /tmp/cycle-paper
target/debug/pm-engine paired-resim /tmp/cycle-paper
```

Read the session from INFO. Each service restart increments it and starts paused.
Rotation never resumes an operator-paused account. Policy/origin/quote window/model
delay changes require a fresh experiment; startup rejects changes to the recorded
cycle policy. The service now records policy version 2. An existing version 1 cycle
upgrades through one durable `cycle_start` input with otherwise identical fields;
old observations retain their original interpretation. Older binaries refuse the
upgraded journal. This does not retry old responses or reset funds/halt state.

The optional `market_proxy` follows the existing stream proxy contract. For public
HTTP discovery/results, `cycle.lifecycle_proxy` independently accepts an explicit
numeric-loopback HTTP proxy such as `http://127.0.0.1:7890`. Use it only when that
local proxy is already running and routing is needed. CONNECT retains end-to-end
certificate/hostname verification against the fixed public origins, the two-second
connection and three-second call limits, and the response bound. Environment proxy
variables are ignored. Omit the field for direct connections. A proxy cannot be
combined with loopback HTTP fixture origins, accept credentials or redirect requests.
`config_sha256` includes the admitted market registry and therefore changes as
markets are discovered; the recorded account parameters remain fixed. After a
restart, a reference snapshot may lack the start-of-window TWAP anchor. The model
then waits for adequate coverage, potentially until the next window.

## Read the results

`lifecycle.markets` retains every admitted market, its metadata, last receipt,
fault, result provenance and paper payout. `lifecycle.last` identifies the latest
request, HTTP status, response size/hash and static fault. `sources.books` lists
only eligible current/future subscriptions; a removed subscription does not erase
its market or holdings. Freshness is 30 seconds for metadata and the existing
2-second book barrier. Slow HTTP does not execute in the control/event owner.
One HTTP request runs at a time, with at least two seconds between request starts.
Discovery alternates with round-robin checks of expired conditions, including
previously accepted results. A larger registry lengthens the result polling cycle.
Reader retirement signals all old workers before bounded joins (up to their
network deadline); queued stale events are rejected after a pause in the owner.
The owner uses the [checked local clock](PAIRED_CLOCK_DESIGN.md), shared with the
fixed-market service. INFO reports its bounds under `local_clock`; it is not an
exchange clock qualification. Metadata rotation must retain a healthy reference
connection. The cycle fixture now preserves failed journals and diagnostics
before temporary-directory cleanup so a retention assertion can be investigated.

Expiry cancels quotes and unsubscribes books. Inventory/cost stays reserved until
an explicit result is accepted. A 0/1 market price or `closed` flag never credits
cash. Result responses must identify the same binary condition, provide two
payouts totaling 1,000,000 micros per share, and include valid time/block/transaction/
log provenance. Missing, malformed, stale, early, unsupported or HTTP-failed replies
leave funds locked. Changed metadata identity fences that market. New snapshots
are required after the service removes and later restores its subscription.
Policy 2 accepts omitted/null `market_type` only for already validated standard CTF
Up/Down metadata. An explicit value must be `BINARY`; other routes still require
that explicit value. See the [compatibility and upgrade contract](PAIRED_RESOLUTION_COMPAT.md).

The result API is an indexer, **not finalized chain evidence**. The model
`public-resolution-paper-model-v1` assumes remaining simulated fills finalize
after `settlement_delay_ms` following the later of expiry or the last fill. Only
then are inventory tokens burned in the paper ledger and cash credited. It does
not model late-fill rollback probabilities, oracle revisions or redemption costs.
Prior explicit reversed fills remain reversed. A conflicting validated terminal
outcome, a later nonterminal row or a disappearing accepted result latches
`lifecycle.halted`, pauses and
refuses Resume; the account must be reviewed in a new experiment. It never silently
rewrites credited cash. HTTP/parse failures alone cannot establish such a conflict.

`realized_pnl_micros` sums credited payouts less final trade cash and fees.
Unresolved inventory is not reported as realized profit. Payout rounds down per
instrument. Duplicate result observations do not duplicate credits. Cash/inventory
and all prior execution identities remain in the same account.

## Limits and evidence

Resident limits are 128 markets, 256 tokens, 512 order objects and 4096 fills.
[Terminal order retention](PAIRED_ORDER_RETENTION.md) allows lifetime order creation
beyond 512 without replacing the account or matcher. [Settled-market archival](PAIRED_MARKET_ARCHIVE_RUNBOOK.md)
also permits more lifetime markets and executions while preserving historical
identity and payout checks. Unresolved holdings remain resident; new admission
and execution still fail at their capacity bounds. [Paired log rotation](PAIRED_LOG_RUNBOOK.md) removes the cumulative
100,000-input/64 MiB stop: logs retain up to 4096 segments of at most 64 MiB each,
and old input retries are checked from disk. The journal retains accounting history
and cash is never reset to extend a run. Long-duration operation and fill calibration
remain unqualified. This does not qualify the system for unattended live trading.

The [design](PAIRED_CYCLE_DESIGN.md) links official API contracts. A public Gamma
read of `btc-updown-5m-1795879800` succeeded; its exact body is
`fixtures/paired/public-discovery.json` and is parsed by a regression test. The
public result endpoint originally returned HTTP 403. A later real Rust probe read
both public endpoints successfully using an explicit local CONNECT proxy; its
unchanged result body is `fixtures/paired/public-resolution.json`. That response
exposed the optional-type incompatibility corrected by policy 2. Direct connections
timed out on this host. [Captured evidence](evidence/public-resolution/README.md)
separates these real reads from synthetic paper trades and verifies old-binary
migration, losing/winning payouts, recovery and resimulation. This is not evidence
of reference entitlement, real fills or successful chain redemption.

The read-only probe does not need CLOB/Chainlink credentials or a paper account:

```sh
cargo run -p pm-feeds --example lifecycle_probe --locked -- btc-updown-5m-1795879800 > /tmp/capture.json
# If an existing local proxy is required, add http://127.0.0.1:7890 before the redirection.
python3 scripts/smoke_public_resolution.py --binary target/debug/pm-engine --capture /tmp/capture.json
```

The accounting proof uses historical public discovery plus synthetic books,
reference prices and trades. Without `--capture`, it uses the checked result fixture
and a deterministic recorded-input clock. It never makes network requests.

`scripts/ci_paired_stream.sh` runs both the old fixed-market proof and cycle
debug/release/crash proofs. `scripts/smoke_paired_cycle.py --rollover` adds a real
wall-clock window boundary (up to about seven minutes). The normal CI case seeds one
earlier simulated fill offline, then discovers/trades the current window over
actual local HTTP/WebSocket/control processes. The crash case kills after durable
payout and before publication, then reopens and resimulates with a binary built
without `paired-stream`. The offline commands make no network requests.
See [checked evidence](evidence/paired-cycle/README.md).
